//! **How fast a model answers on OpenRouter** (#632), for the Agent Config
//! card's "Fastest" sort.
//!
//! OpenRouter reports speed per endpoint, not per model:
//! `GET /models/{author}/{slug}/endpoints` gives each provider serving the
//! model a `throughput_last_30m` (output tokens per second) and a
//! `latency_last_30m` (time to first token, ms), each as p50/p75/p90/p99.
//! Its docs: "Only visible when authenticated with an API key or cookie;
//! returns null for unauthenticated requests". MEASURED 2026-09-30 without a
//! key: null on all 77 endpoints of four models. So it is asked with the key,
//! one request per model, and only for the models a person is looking at.
//!
//! A model's speed here is its **fastest endpoint's** median: what OpenRouter
//! can give, not what a turn routed by price will get. The card says "up to".

use crate::config;
use anyhow::Result;
use serde::Deserialize;
use serde::Serialize;
use std::path::Path;

/// How long an answer is used before it is asked again: OpenRouter's own
/// window.
pub(crate) const FRESH_SECS: u64 = 30 * 60;

/// The most models one ask covers: the card's list shows at most this many.
pub(crate) const MOST: usize = 60;

/// One endpoint listing is a few kilobytes per provider; 32 providers came to
/// 61 KB for one model on 2026-09-30. A megabyte is far more than any needs.
const LISTING_LIMIT: u64 = 1024 * 1024;

/// How many listings are asked for at once.
const AT_ONCE: usize = 6;

/// A model's fastest endpoint over the last 30 minutes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Speed {
    /// Median output tokens per second.
    pub(crate) tps: f64,
    /// Median time to first token, in milliseconds, where it was reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) ttft_ms: Option<f64>,
}

/// The fastest endpoint in one `/endpoints` answer, by median throughput.
/// `None` when no endpoint reports one.
pub(crate) fn fastest(body: &[u8]) -> Option<Speed> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    v["data"]["endpoints"]
        .as_array()?
        .iter()
        .filter_map(|e| {
            let tps = e["throughput_last_30m"]["p50"]
                .as_f64()
                .filter(|t| *t > 0.0)?;
            Some(Speed {
                tps,
                ttft_ms: e["latency_last_30m"]["p50"].as_f64(),
            })
        })
        .max_by(|a, b| a.tps.total_cmp(&b.tps))
}

/// **A model id as the endpoints path takes it**: OpenRouter's copy suffix
/// (`:free`) dropped, and only the characters an id is made of, so nothing a
/// card sends reaches the path as anything but `author/slug`. **Each segment
/// starts with a letter or digit**: a segment of dots passed the character
/// check, and `../keys` would have reached `/api/v1/keys/endpoints` with the
/// key (deploy's review of #640).
fn endpoints_path(id: &str) -> Option<String> {
    let plain = id.split(':').next()?;
    let (author, slug) = plain.split_once('/')?;
    let ok = |s: &str| {
        s.len() <= 100
            && s.starts_with(|c: char| c.is_ascii_alphanumeric())
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-_~".contains(c))
    };
    (ok(author) && ok(slug)).then(|| format!("models/{author}/{slug}/endpoints"))
}

/// Each provider's answers, by [`crate::catalogues::key`] and model id, with
/// when each was asked.
#[derive(Default, Serialize, Deserialize)]
struct Known {
    #[serde(default)]
    by_provider: std::collections::BTreeMap<String, std::collections::BTreeMap<String, Asked>>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Asked {
    at: u64,
    speed: Option<Speed>,
}

fn known(home: &Path) -> vilago_core::json::Store<Known> {
    vilago_core::json::Store::new(home.join("speeds.json"))
}

/// **The speeds of `ids` on `person`'s provider `name`** (#632): from what
/// was asked in the last [`FRESH_SECS`], and the rest asked of OpenRouter
/// now. At most [`MOST`] ids; one that is not an `author/slug` id is left
/// out. A provider that is not OpenRouter, or has no key, is refused by name.
///
/// **Blocking**: up to [`MOST`] requests, [`AT_ONCE`] at a time.
pub(crate) fn speeds_for(
    home: &Path,
    cfg: &config::Config,
    person: &vilago_core::HumanId,
    name: &str,
    ids: &[String],
    now: u64,
) -> Result<std::collections::BTreeMap<String, Option<Speed>>> {
    let choices = crate::providers::Choices::for_person(home, cfg, person)?;
    let Some(chosen) = choices.get(name, None) else {
        anyhow::bail!("{name} is not a provider {} may use", person.0);
    };
    let config::Provider::OpenaiCompatible { base_url, .. } = &chosen.provider else {
        anyhow::bail!("{name} is not OpenRouter; speeds are only known there");
    };
    if !vilago_core::http::is_openrouter(base_url) {
        anyhow::bail!("{name} is not OpenRouter; speeds are only known there");
    }
    let Some(key) = chosen.provider.api_key(&chosen.base)? else {
        anyhow::bail!("{name} has no key, and OpenRouter shows speeds only with one");
    };
    let k = crate::catalogues::key(chosen.paid_by.as_ref(), name);
    speeds_at(
        home,
        &k,
        base_url,
        &vilago_core::Secret::from(key.as_str()),
        ids,
        now,
    )
}

/// [`speeds_for`] once the provider is known to be OpenRouter: at `base_url`
/// with `key`, kept under `k`. A test's stand-in server is reached here.
fn speeds_at(
    home: &Path,
    k: &str,
    base_url: &str,
    key: &vilago_core::Secret,
    ids: &[String],
    now: u64,
) -> Result<std::collections::BTreeMap<String, Option<Speed>>> {
    let mut wanted: Vec<&String> = Vec::new();
    for id in ids {
        if endpoints_path(id).is_some() && !wanted.contains(&id) && wanted.len() < MOST {
            wanted.push(id);
        }
    }
    let had = known(home).load();
    let mine = had.by_provider.get(k);
    let fresh = |id: &String| {
        mine.and_then(|m| m.get(id))
            .filter(|a| now.saturating_sub(a.at) < FRESH_SECS)
            .copied()
    };
    let ask: Vec<&String> = wanted
        .iter()
        .copied()
        .filter(|id| fresh(id).is_none())
        .collect();
    let base = base_url.trim_end_matches('/');
    let mut asked: Vec<(String, Option<Speed>)> = Vec::new();
    for chunk in ask.chunks(AT_ONCE) {
        let got: Vec<(String, Option<Speed>)> = std::thread::scope(|s| {
            let handles: Vec<_> = chunk
                .iter()
                .map(|id| {
                    s.spawn(move || {
                        let path = endpoints_path(id).expect("checked above");
                        let speed = vilago_core::http::get_bounded(
                            &format!("{base}/{path}"),
                            Some(key),
                            LISTING_LIMIT,
                            std::time::Duration::from_secs(15),
                        )
                        .ok()
                        .filter(|(status, _)| *status == 200)
                        .and_then(|(_, body)| fastest(body.as_bytes()));
                        ((*id).clone(), speed)
                    })
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        asked.extend(got);
    }
    if !asked.is_empty() {
        known(home).update(|all| {
            let m = all.by_provider.entry(k.to_string()).or_default();
            for (id, speed) in &asked {
                m.insert(
                    id.clone(),
                    Asked {
                        at: now,
                        speed: *speed,
                    },
                );
            }
        })?;
    }
    let mut out = std::collections::BTreeMap::new();
    for id in wanted {
        let speed = match asked.iter().find(|(a, _)| a == id) {
            Some((_, s)) => *s,
            None => fresh(id).and_then(|a| a.speed),
        };
        out.insert(id.clone(), speed);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// An endpoints listing with these p50s: `(tps, ttft_ms)`, null when
    /// `None`, as OpenRouter's is without a key.
    fn listing(eps: &[Option<(f64, f64)>]) -> String {
        let eps: Vec<serde_json::Value> = eps
            .iter()
            .map(|e| match e {
                Some((t, l)) => serde_json::json!({"provider_name": "p",
                    "throughput_last_30m": {"p50": t, "p90": t / 2.0},
                    "latency_last_30m": {"p50": l, "p90": l * 2.0}}),
                None => serde_json::json!({"provider_name": "p",
                    "throughput_last_30m": null, "latency_last_30m": null}),
            })
            .collect();
        serde_json::json!({"data": {"id": "x", "endpoints": eps}}).to_string()
    }

    /// **A stand-in OpenRouter**: `GET …/models/{a}/{s}/endpoints` with the
    /// key answers `listing` for `a/s` (404 for one it does not have), and
    /// each request is counted.
    fn openrouter_at(listings: Vec<(&'static str, String)>) -> (String, Arc<AtomicUsize>) {
        use std::io::{BufRead as _, Write as _};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/api/v1", l.local_addr().unwrap());
        let asked = Arc::new(AtomicUsize::new(0));
        let counted = asked.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                counted.fetch_add(1, Ordering::SeqCst);
                let mut r = std::io::BufReader::new(s.try_clone().unwrap());
                let mut first = String::new();
                r.read_line(&mut first).unwrap();
                let mut keyed = false;
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    keyed |= h
                        .to_ascii_lowercase()
                        .starts_with("authorization: bearer sk-or");
                    if h == "\r\n" || h.is_empty() {
                        break;
                    }
                }
                let path = first.split(' ').nth(1).unwrap_or("").to_string();
                let found = listings
                    .iter()
                    .find(|(id, _)| path == format!("/api/v1/models/{id}/endpoints"));
                let (status, body) = match (keyed, found) {
                    (false, _) => ("401 Unauthorized", "{}".to_string()),
                    (true, Some((_, b))) => ("200 OK", b.clone()),
                    (true, None) => ("404 Not Found", "{}".to_string()),
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (base, asked)
    }

    /// **The fastest endpoint, by its median**, with that endpoint's time to
    /// first token; an endpoint that reports nothing is passed over, and a
    /// listing where none reports is no speed.
    #[test]
    fn a_models_speed_is_its_fastest_endpoints_median() {
        let s = fastest(listing(&[Some((40.0, 900.0)), None, Some((182.4, 410.0))]).as_bytes());
        assert_eq!(
            s,
            Some(Speed {
                tps: 182.4,
                ttft_ms: Some(410.0)
            })
        );
        assert_eq!(fastest(listing(&[None, None]).as_bytes()), None);
        assert_eq!(fastest(b"not json"), None);
    }

    /// **Only an `author/slug` id reaches the path**, with OpenRouter's copy
    /// suffix dropped; anything else is not asked.
    #[test]
    fn only_an_author_and_slug_reach_the_path() {
        assert_eq!(
            endpoints_path("google/gemma-4-31b-it:free").as_deref(),
            Some("models/google/gemma-4-31b-it/endpoints")
        );
        for bad in [
            "sonnet",
            "../etc/passwd",
            "a/../b",
            "a/b/c",
            "a/b c",
            "/x",
            "a/",
            "../keys",
            "../..",
            "./x",
            "a/..",
            "a/.b",
            "-a/b",
        ] {
            assert_eq!(endpoints_path(bad), None, "{bad}");
        }
    }

    /// **Asked with the key once per model, kept for half an hour, then asked
    /// again**; a model OpenRouter has no listing for is no speed, and an id
    /// that is not one is left out of the answer.
    #[test]
    fn speeds_are_asked_once_and_kept_for_half_an_hour() {
        let (base, asked) = openrouter_at(vec![
            (
                "deepseek/deepseek-v4.1-flash",
                listing(&[Some((182.4, 410.0))]),
            ),
            ("z-ai/glm-5.3-flash", listing(&[None])),
        ]);
        let home = vilago_core::test_support::scratch("speeds-kept");
        let key = vilago_core::Secret::from("sk-or-test");
        let ids: Vec<String> = [
            "deepseek/deepseek-v4.1-flash",
            "z-ai/glm-5.3-flash",
            "nobody/missing",
            "not an id",
            "deepseek/deepseek-v4.1-flash",
        ]
        .map(String::from)
        .to_vec();
        let now = 1_000_000;
        let got = speeds_at(&home, "or", &base, &key, &ids, now).unwrap();
        assert_eq!(asked.load(Ordering::SeqCst), 3, "once each, the repeat not");
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got["deepseek/deepseek-v4.1-flash"].unwrap().tps, 182.4);
        assert_eq!(got["z-ai/glm-5.3-flash"], None);
        assert_eq!(got["nobody/missing"], None);

        let again = speeds_at(&home, "or", &base, &key, &ids, now + FRESH_SECS - 1).unwrap();
        assert_eq!(asked.load(Ordering::SeqCst), 3, "kept for half an hour");
        assert_eq!(again, got);
        speeds_at(&home, "or", &base, &key, &ids[..1], now + FRESH_SECS).unwrap();
        assert_eq!(asked.load(Ordering::SeqCst), 4, "then asked again");

        let many: Vec<String> = (0..MOST + 5).map(|n| format!("m/model-{n}")).collect();
        let capped = speeds_at(&home, "or2", &base, &key, &many, now).unwrap();
        assert_eq!(capped.len(), MOST, "at most MOST in one ask");
    }
}
