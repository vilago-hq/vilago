//! **Scheduled jobs carried between harnesses as a file** (#874):
//! dc-claude-channel's `.schedules.yaml`, which n-way imports unchanged, read
//! here the same way, so a person moving from n-way drops their export into
//! the chat it belongs to.
//!
//! ```yaml
//! version: 1
//! exported_at: "2026-10-06T08:00:00Z"
//! source_chat_id: 12
//! schedules:
//!   - cron: "0 7 * * *"
//!     prompt: "Good morning..."
//!     recurring: true
//!     expires_at: "2026-12-31T00:00:00Z"   # optional
//! ```
//!
//! **What the format does not carry is deliberate, on their side and here**
//! (n-way's `schedule/portable.go` records why): no job id, so importing twice
//! makes a second set; and no chat, so every job binds to the chat the file was
//! sent in. `source_chat_id` and `exported_at` are provenance, and ignored.
//!
//! The file arrives over Delta Chat, so it is untrusted input: a version other
//! than 1, an expression this harness does not take, or an entry over the
//! limits refuses the whole file, naming what is wrong, before anything is
//! stored.

use anyhow::{anyhow, bail, Context, Result};
use yaml_rust2::parser::{Event, Parser};
use yaml_rust2::{Yaml, YamlLoader};

/// The one version this understands.
pub const VERSION: i64 = 1;

/// The longest cron expression taken, as dc-claude-channel's exporter bounds it.
pub const MAX_CRON: usize = 120;

/// The longest prompt taken. dc-claude-channel's and n-way's bound is 4000;
/// this is 8000, because prompts carried over are rewritten for this harness
/// -- paths into the room, agents' names -- and come out longer.
pub const MAX_PROMPT: usize = 8000;

/// The most jobs one file may hold. n-way's busiest chat had four, and every
/// recurring job is a turn each time it fires; a file of more than this is a
/// mistake or an attack, and is refused rather than half-taken (review of #886).
pub const MAX_SCHEDULES: usize = 100;

/// One job in the file.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub cron: String,
    pub prompt: String,
    pub recurring: bool,
    pub expires_at: Option<u64>,
}

/// What a file holds that can be imported now.
#[derive(Debug, Clone, PartialEq)]
pub struct Portable {
    pub entries: Vec<Entry>,
    /// Entries whose `expires_at` had passed, left out and counted.
    pub skipped_expired: usize,
}

/// Read a `.schedules.yaml`, as of `now` (unix seconds).
pub fn parse(text: &str, now: u64) -> Result<Portable> {
    refuse_anchors(text)?;
    let docs = YamlLoader::load_from_str(text).map_err(|e| anyhow!("it is not YAML: {e}"))?;
    let doc = docs.first().context("the file is empty")?;
    match &doc["version"] {
        Yaml::BadValue | Yaml::Null => {}
        Yaml::Integer(VERSION) => {}
        other => bail!("it says version {other:?}; only version {VERSION} is understood"),
    }
    let list = doc["schedules"]
        .as_vec()
        .context("it has no `schedules` list")?;
    if list.len() > MAX_SCHEDULES {
        bail!(
            "it holds {} schedules; a file may hold at most {MAX_SCHEDULES}",
            list.len()
        );
    }
    let mut out = Portable {
        entries: Vec::new(),
        skipped_expired: 0,
    };
    for (n, item) in list.iter().enumerate() {
        let at = n + 1;
        let cron = item["cron"]
            .as_str()
            .with_context(|| format!("schedule {at} has no `cron`"))?
            .trim()
            .to_string();
        if cron.len() > MAX_CRON {
            bail!("schedule {at}'s cron is over {MAX_CRON} characters");
        }
        crate::schedule::parse(&cron).with_context(|| format!("schedule {at}"))?;
        let prompt = item["prompt"]
            .as_str()
            .with_context(|| format!("schedule {at} has no `prompt`"))?
            .trim()
            .to_string();
        if prompt.is_empty() {
            bail!("schedule {at}'s prompt is empty");
        }
        if prompt.chars().count() > MAX_PROMPT {
            bail!("schedule {at}'s prompt is over {MAX_PROMPT} characters");
        }
        // As n-way's struct reads it: absent is false.
        let recurring = match &item["recurring"] {
            Yaml::Boolean(b) => *b,
            Yaml::BadValue | Yaml::Null => false,
            other => bail!("schedule {at}'s `recurring` is {other:?}, not true or false"),
        };
        let expires_at = match &item["expires_at"] {
            Yaml::BadValue | Yaml::Null => None,
            Yaml::String(s) => {
                Some(crate::schedule::parse_time(s).with_context(|| format!("schedule {at}"))?)
            }
            other => bail!("schedule {at}'s `expires_at` is {other:?}, not a time"),
        };
        if expires_at.is_some_and(|e| e <= now) {
            out.skipped_expired += 1;
            continue;
        }
        out.entries.push(Entry {
            cron,
            prompt,
            recurring,
            expires_at,
        });
    }
    Ok(out)
}

/// **No anchors and no aliases, refused before anything is loaded** (review
/// of #886). `YamlLoader` expands an alias by cloning what it names, so a few
/// hundred bytes of nested aliases -- "billion laughs" -- become gigabytes,
/// and the harness is one process for every person on the box. A schedules
/// file has no use for either, so the event stream is read first and any
/// anchor or alias refuses the file; nothing is expanded.
fn refuse_anchors(text: &str) -> Result<()> {
    let mut events = Parser::new_from_str(text);
    loop {
        let (event, _) = events
            .next_token()
            .map_err(|e| anyhow!("it is not YAML: {e}"))?;
        match event {
            Event::StreamEnd => return Ok(()),
            Event::Alias(_) => bail!(
                "it uses a YAML alias (`*name`); a schedules file is plain values, and \
                 aliases are refused"
            ),
            Event::Scalar(_, _, anchor, _)
            | Event::SequenceStart(anchor, _)
            | Event::MappingStart(anchor, _)
                if anchor > 0 =>
            {
                bail!(
                    "it uses a YAML anchor (`&name`); a schedules file is plain values, and \
                     anchors are refused"
                )
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_789_372_800; // 2026-09-14 08:00 UTC

    /// **An n-way export reads as it was written**: block-scalar prompts,
    /// provenance ignored, an expired entry left out and counted.
    #[test]
    fn an_n_way_export_reads_as_written() {
        let text = r#"version: 1
exported_at: "2026-10-06T08:00:00Z"
source_chat_id: 12
schedules:
  - cron: "0 7 * * *"
    prompt: |
      Good morning, Yuki!
      Search the web for a fact.
    recurring: true
  - cron: "30 9 * * 1-5"
    prompt: "Weekday run"
    recurring: true
    expires_at: "2027-01-01T00:00:00Z"
  - cron: "0 3 * * *"
    prompt: "Long gone"
    recurring: true
    expires_at: "2026-01-01T00:00:00Z"
  - cron: "15 14 1 10 *"
    prompt: "Once"
"#;
        let p = parse(text, NOW).unwrap();
        assert_eq!(p.skipped_expired, 1);
        assert_eq!(p.entries.len(), 3);
        assert_eq!(
            p.entries[0].prompt,
            "Good morning, Yuki!\nSearch the web for a fact."
        );
        assert!(p.entries[0].recurring);
        assert_eq!(p.entries[1].expires_at, Some(1_798_761_600));
        assert!(
            !p.entries[2].recurring,
            "absent `recurring` is a one-shot, as n-way reads it"
        );
    }

    /// **The whole file is refused, naming why**, before anything is stored.
    #[test]
    fn a_bad_file_is_refused_and_says_why() {
        let refused = |text: &str| format!("{:#}", parse(text, NOW).unwrap_err());
        assert!(refused("version: 2\nschedules: []\n").contains("version"));
        assert!(refused("version: 1\n").contains("no `schedules`"));
        assert!(refused("schedules:\n  - prompt: x\n").contains("no `cron`"));
        assert!(
            refused("schedules:\n  - cron: \"0 0 9 * * *\"\n    prompt: x\n").contains("SECONDS")
        );
        assert!(
            refused("schedules:\n  - cron: \"0 9 * * *\"\n    prompt: \"\"\n").contains("empty")
        );
        let long = format!(
            "schedules:\n  - cron: \"0 9 * * *\"\n    prompt: \"{}\"\n",
            "x".repeat(MAX_PROMPT + 1)
        );
        assert!(refused(&long).contains("over"));
        assert!(refused("[not: yaml").contains("not YAML"));
    }

    /// **A nested-alias file is refused without being expanded**: ten levels
    /// of nine, which `YamlLoader` would grow to nine to the tenth copies. The
    /// refusal comes from reading the events, so it is immediate.
    #[test]
    fn an_alias_bomb_is_refused_before_it_is_expanded() {
        let mut text =
            String::from("a0: &a0 [\"x\",\"x\",\"x\",\"x\",\"x\",\"x\",\"x\",\"x\",\"x\"]\n");
        for n in 1..10 {
            let p = n - 1;
            text.push_str(&format!(
                "a{n}: &a{n} [*a{p},*a{p},*a{p},*a{p},*a{p},*a{p},*a{p},*a{p},*a{p}]\n"
            ));
        }
        text.push_str("schedules: []\n");
        let began = std::time::Instant::now();
        let e = format!("{:#}", parse(&text, NOW).unwrap_err());
        assert!(e.contains("anchor") || e.contains("alias"), "{e}");
        assert!(
            began.elapsed() < std::time::Duration::from_secs(5),
            "it was expanded"
        );
    }

    /// An anchor alone is refused too, and an alias to a scalar.
    #[test]
    fn anchors_and_aliases_are_refused_anywhere() {
        let refused = |text: &str| format!("{:#}", parse(text, NOW).unwrap_err());
        assert!(refused("x: &p \"hi\"\nschedules: []\n").contains("anchor"));
        assert!(refused(
            "schedules:\n  - cron: \"0 9 * * *\"\n    prompt: &p \"hi\"\n  - cron: \"0 10 * * *\"\n    prompt: *p\n"
        )
        .contains("anchor"));
    }

    /// **More than [`MAX_SCHEDULES`] is refused, not half-taken.**
    #[test]
    fn a_file_over_the_cap_is_refused() {
        let mut text = String::from("schedules:\n");
        for _ in 0..=MAX_SCHEDULES {
            text.push_str("  - cron: \"0 9 * * *\"\n    prompt: \"x\"\n");
        }
        let e = format!("{:#}", parse(&text, NOW).unwrap_err());
        assert!(e.contains(&format!("at most {MAX_SCHEDULES}")), "{e}");
    }
}
