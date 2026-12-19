//! **Does the suite's verdict hold against a provider that did not read it?**
//!
//! `vilago_core::conformance` is good and has never met a real server. Every
//! adapter passes it against a scripted stub — one we wrote, which cannot
//! disagree with us about the wire. The interesting failures are the ones a
//! fixture cannot reproduce:
//!
//! - **Usage shape.** MEASURED in n-way: Claude Code reports `input_tokens`,
//!   `cache_creation_input_tokens` and `cache_read_input_tokens` as DISJOINT
//!   parts to be summed; OpenRouter's `prompt_tokens` is the WHOLE prompt with
//!   cached tokens as a subset. Both then log "turn read N input tokens", and
//!   adding one to the other is wrong by the entire cache read — nearly the
//!   whole number on a warm session, in the direction that looks plausible.
//!   Whether a third provider matches either is an assumption until run.
//! - **Tool-call encoding.** Ids that must each be answered or the next request
//!   is rejected; providers differ on parallel calls and on what a malformed
//!   `arguments` string looks like.
//! - **Declared versus actual capability.** `vilago_core::models` reports
//!   `tool_call` from models.dev, and that is a DECLARATION. MEASURED here:
//!   Haiku declares tool support and does not call one unprompted, and the
//!   local `gemma4:26b` declares `tools` and could not finish loading in ten
//!   minutes. A declaration rules a model out, never in.
//!
//! ## Running it
//!
//! ```text
//! VILAGO_CONFORMANCE_HOME=~/.vilago-rig cargo test -p vilago --test live_conformance -- --nocapture
//! ```
//!
//! It runs against **every `openai-compatible` provider in that home's
//! `config.toml`**, so adding a provider adds it to the suite rather than
//! needing a second place to remember. Two turns per provider, which is cheap
//! against a local daemon and is not free against a paid one — hence the gate.
//!
//! The printed report IS the record: it names the provider, the model and the
//! date, so "does this provider honour the ceiling" has a dated answer rather
//! than an opinion.

use std::path::{Path, PathBuf};

/// One provider worth pointing the suite at.
struct Target {
    name: String,
    base_url: String,
    model: String,
    api_key: Option<String>,
}

/// The `openai-compatible` providers in a home's configuration.
///
/// Parsed here with a minimal shape rather than through `vilago::config`,
/// because that lives in the binary and an integration test cannot reach it.
/// The cost is that this knows two field names; the alternative is a second
/// list of providers to keep in step, which is worse.
fn targets(home: &Path) -> Vec<Target> {
    // **Every failure here is said out loud.** The first version returned an
    // empty list on a read error, a parse error or a missing table alike, and
    // the test then reported "no openai-compatible provider" — which is a true
    // sentence about three different situations and points at the wrong one.
    let text = std::fs::read_to_string(home.join("config.toml"))
        .unwrap_or_else(|e| panic!("reading {}: {e}", home.join("config.toml").display()));
    // `toml::Table`, not `toml::Value`. In toml 0.9 `Value: FromStr` parses a
    // VALUE, so a whole document fails with "unexpected content, expected
    // nothing" pointing at line 1 — which reads as a corrupt file rather than
    // as the wrong type. MEASURED against a config `tomllib` parses happily.
    let doc: toml::Table = text
        .parse()
        .unwrap_or_else(|e| panic!("{}/config.toml is not valid TOML: {e}", home.display()));
    let providers = doc
        .get("providers")
        .and_then(|p| p.as_table())
        .unwrap_or_else(|| panic!("{}/config.toml has no [providers]", home.display()));
    let mut out = Vec::new();
    for (name, p) in providers {
        if p.get("kind").and_then(|k| k.as_str()) != Some("openai-compatible") {
            continue;
        }
        let key = match (
            p.get("api_key").and_then(|k| k.as_str()),
            p.get("api_key_file").and_then(|k| k.as_str()),
        ) {
            (Some(k), _) => Some(k.to_string()),
            (None, Some(f)) => {
                let path = if f.starts_with('/') {
                    PathBuf::from(f)
                } else {
                    home.join(f)
                };
                // A provider whose key file is missing is skipped rather than
                // failed: an install configured for a provider it has no
                // credential for is an ordinary state, not a conformance
                // result.
                match std::fs::read_to_string(path) {
                    Ok(k) if !k.trim().is_empty() => Some(k.trim().to_string()),
                    _ => continue,
                }
            }
            (None, None) => None,
        };
        let (Some(base_url), Some(model)) = (
            p.get("base_url").and_then(|b| b.as_str()),
            p.get("model").and_then(|m| m.as_str()),
        ) else {
            continue;
        };
        out.push(Target {
            name: name.clone(),
            base_url: base_url.to_string(),
            model: model.to_string(),
            api_key: key,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[test]
#[ignore = "live: needs VILAGO_CONFORMANCE_HOME (two turns a provider)"]
fn every_configured_provider_passes_the_suite() {
    let home = std::env::var("VILAGO_CONFORMANCE_HOME").expect(
        "this live test was run without VILAGO_CONFORMANCE_HOME: set it to a home whose \
         config.toml names the providers to check (two turns each; not free against a paid one)",
    );
    let home = PathBuf::from(home);
    let targets = targets(&home);
    assert!(
        !targets.is_empty(),
        "no openai-compatible provider in {}. This is a failure and not a skip: \
         the run was asked for and found nothing to check.",
        home.join("config.toml").display()
    );

    let mut failed: Vec<String> = Vec::new();
    for t in &targets {
        let rt = vilago_openai::ChatCompletions::new(
            t.name.clone(),
            t.base_url.clone(),
            t.api_key.clone().map(Into::into),
            t.model.clone(),
        )
        .expect("constructing an adapter must not need the network");

        let report = vilago_core::conformance::run(&rt);
        // The report IS the record, so it says what was run and when.
        println!(
            "\n=== {} — {} at {} — {} ===",
            t.name,
            t.model,
            t.base_url,
            humantime()
        );
        print!("{}", report.summary());

        // **Unexercised is not a pass, and is not a failure either.** A real
        // model may decline to call a tool, which says something about the
        // model and nothing about the adapter. Named so a half-run suite is not
        // mistaken for evidence.
        for c in report.unexercised() {
            println!("  (not exercised: {} — {})", c.name, c.matters);
        }
        // **A check that applies and cannot be run is a FAILURE here**, not a
        // note. `passed()` cannot see it and neither can `unexercised()`, so
        // without this a provider could be called conforming with the refusal
        // invariant untested and nobody the wiser -- the false-clean the suite
        // exists to prevent, one level up. Raised in review of #80.
        for c in report.unreachable() {
            println!("  (UNREACHABLE: {} — {})", c.name, c.matters);
        }
        if !report.passed() || !report.unreachable().is_empty() {
            failed.push(format!("{} ({})", t.name, t.model));
        }
    }

    assert!(
        failed.is_empty(),
        "these providers do not satisfy the contract the trait promises: {failed:?}"
    );
    println!("\n{} provider(s) checked, all passed", targets.len());
}

/// The date, so a printed report is evidence rather than an assertion.
///
/// Computed rather than pulled in: this is a label on a test's output, and a
/// date library for it would be a dependency the workspace carries for ever.
/// Civil-date conversion from days since the epoch, which is a known algorithm
/// and is why it is written out rather than approximated.
fn humantime() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    // Howard Hinnant's civil_from_days, shifted so the era starts on 0000-03-01.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}
