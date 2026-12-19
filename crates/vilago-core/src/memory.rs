//! Per-instance memory, with provenance on every record.
//!
//! ADR 0001 §8: *"Every memory record carries provenance — `{chat, audience,
//! learned_at}` — written at the same time as the content, in the same record.
//! Provenance added later is provenance guessed later."*
//!
//! Under the v1 invariant (ADR 0001 §5) every agent's memory derives only from
//! rooms its human was in, so the disclosure check is trivially satisfied and
//! the restricted tier is **not built**. Provenance is recorded anyway, because
//! the invariant will eventually be broken on purpose and the data has to exist
//! by then.
//!
//! Scope is per `(human, agent)` — never per definition. ADR 0002/#62 in n-way
//! settled the neighbouring case: two humans' copies of one definition sharing a
//! workspace merges the memories with nothing erroring.

use crate::ids::{ConvId, InstanceKey};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// Where a memory came from, and who was in the room when it was learned.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Provenance {
    pub conv: ConvId,
    /// The room's name as a person would say it. The `conv` grpid remains the
    /// identity — a name can change and is not unique — but a crossing shown as
    /// "QkQMW8UYzApqnoIzVnEKH3K1" is not legible to anyone, which makes ADR 0002
    /// §6's visible-on-inspection requirement unsatisfiable in practice.
    #[serde(default)]
    pub conv_name: Option<String>,
    /// Everyone else present when this was learned. The disclosure rule reads
    /// this — but through [`Self::known_audience`], never directly, because an
    /// empty vector here does not mean an empty room. See
    /// [`Self::audience_resolved`].
    pub audience: Vec<String>,
    /// Whether [`Self::audience`] was actually resolved from the room.
    ///
    /// **`#[serde(default)]`, and `false` is the unknown one on purpose.**
    /// Three different things used to produce an empty `audience` and nothing
    /// told them apart: a room genuinely holding nobody else, a resolution that
    /// failed, and **every record written before this field existed**. The
    /// third is the dangerous one — the answer turn used to write the sender
    /// alone and every other turn wrote nothing, so the whole existing corpus
    /// is wrong rather than merely empty, including the records whose audience
    /// is NOT empty.
    ///
    /// Without this, the first person to implement `disclosable` finds it
    /// returns nothing for every legacy record and has an obvious, wrong fix to
    /// hand: `if audience.is_empty() { return true }` — which inverts the
    /// default for the entire corpus and for every future resolution failure.
    /// The zero value being the restrictive one is what makes that fix
    /// unavailable rather than merely discouraged.
    #[serde(default)]
    pub audience_resolved: bool,
    pub learned_at: String,
    /// **Kept from a ring note** (#1508): on a reduced turn -- a note from the
    /// person's ring, a job one scheduled, or work on a row one raised or
    /// touched. A link is weaker proof than a signed message (ADR 0012), so
    /// what it kept says so wherever it is shown, and replaces only what a
    /// ring note kept. Written absent when false, so records from before it
    /// existed read as typed, and an older build reads the line and ignores
    /// the mark.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ring: bool,
}

/// How a memory a ring note kept is labelled wherever it is shown: in the
/// paste at the top of a turn and in `recall`.
pub const FROM_A_RING_NOTE: &str = "from a ring note";

impl Provenance {
    /// Who else was in the room, or `None` when that is not known.
    ///
    /// **The only way the disclosure rule should read the audience.** It cannot
    /// be answered with a `Vec`, because the empty one is ambiguous; returning
    /// `Option` makes the unknown case something a caller has to decide about
    /// rather than something it can fall into.
    pub fn known_audience(&self) -> Option<&[String]> {
        self.audience_resolved.then_some(self.audience.as_slice())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub id: u64,
    pub text: String,
    pub provenance: Provenance,
    /// **This record corrects an earlier one** (#300), which is then no longer
    /// shown. Written absent rather than `null`: `serde(default)` does not
    /// cover a present `null`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<u64>,
    /// **This line takes an earlier record back** (#300), with the reason as
    /// its text. Neither it nor what it forgets is shown. The line stays in the
    /// file; what it forgets stays as its id and provenance, with its text
    /// removed (#317).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forgets: Option<u64>,
}

/// One instance's memory. Two tiers exist by design (`docs/architecture.md` §5);
/// this is the **labeled** one. Workspace files are the other, and stay
/// unlabeled scratch — provenance cannot be attached to a paragraph of markdown.
pub struct Memory {
    path: PathBuf,
}

impl Memory {
    pub fn open(root: &Path, key: &InstanceKey) -> Result<Self> {
        let dir = root.join(key.path());
        fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        Ok(Self {
            path: dir.join("memory.jsonl"),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// **The id is assigned and the line written under one lock** (#298).
    ///
    /// It was `all().len() + 1`, read outside any lock: conversations run
    /// concurrently, so two turns of one agent could each read the same length
    /// and write the same id -- harmless while nothing addressed a record by
    /// its number, and wrong as soon as `forget` and `replaces` do.
    /// [`crate::jsonl::Appender`] is the store's one fix for that, shared with
    /// the timeline and the task store.
    pub fn remember(&self, text: &str, prov: Provenance) -> Result<Record> {
        crate::jsonl::Appender::<Record>::new(self.path.clone()).append(|id| Record {
            id,
            text: text.to_string(),
            provenance: prov,
            replaces: None,
            forgets: None,
        })
    }

    /// **Remember `text` in place of record `old`** (#300). The old record
    /// stops being shown; the file keeps both, so the correction has a history.
    ///
    /// Decided and written under one lock, so the check that `old` is a memory
    /// still shown cannot go stale before the line lands. Refused -- and nothing
    /// written -- when it is not.
    ///
    /// **A ring note replaces only what a ring note kept** (#1508): replacing
    /// a typed memory takes it back, which is `forget`'s, and a ring note
    /// can't forget.
    pub fn supersede(&self, old: u64, text: &str, prov: Provenance) -> Result<Record> {
        crate::jsonl::Appender::<Record>::new(self.path.clone()).update(|all, id| {
            still_shown(all, old)?;
            if prov.ring && all.iter().any(|r| r.id == old && !r.provenance.ring) {
                anyhow::bail!(
                    "#{old} wasn't kept from a ring note, so a ring note can't replace it: \
                     remember this as a new memory, or ask in a typed message to replace #{old}"
                );
            }
            Ok(Record {
                id,
                text: text.to_string(),
                provenance: prov,
                replaces: Some(old),
                forgets: None,
            })
        })
    }

    /// **Take record `old` back** (#300): it is wrong or no longer true. A line
    /// is appended, carrying the reason. Refused, and nothing written, when
    /// `old` is not a memory still shown.
    ///
    /// **Its text is removed from the file** (#317): a person who says "forget
    /// my passport number" expects it gone from the disk, not just unused. The
    /// record keeps its id and provenance, so the correction has a history
    /// without the content. So does every earlier version it replaced, and any
    /// record forgotten before this was done.
    ///
    /// One [`crate::jsonl::Appender::rewrite`]: the check, the forget line and
    /// the removal are written as one file replaced by rename, so a crash
    /// leaves the old file or the new one, never the line without the removal.
    pub fn forget(&self, old: u64, reason: &str, prov: Provenance) -> Result<Record> {
        crate::jsonl::Appender::<Record>::new(self.path.clone()).rewrite(|mut all, id| {
            still_shown(&all, old)?;
            let why = reason.trim();
            let line = Record {
                id,
                text: if why.is_empty() {
                    "forgotten".to_string()
                } else {
                    why.to_string()
                },
                provenance: prov,
                replaces: None,
                forgets: Some(old),
            };
            all.push(line.clone());
            remove_forgotten_text(&mut all);
            Ok((all, line))
        })
    }

    /// **Every record still shown** (#300): not taken back, not replaced by a
    /// newer one, and not itself a line of forgetting. What `recall` searches
    /// and what reaches a turn; [`Memory::all`] still returns everything.
    pub fn visible(&self) -> Result<Vec<Record>> {
        let all = self.all()?;
        let gone = hidden(&all);
        Ok(all
            .into_iter()
            .filter(|r| r.forgets.is_none() && !gone.contains_key(&r.id))
            .collect())
    }

    pub fn all(&self) -> Result<Vec<Record>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for line in BufReader::new(File::open(&self.path)?).lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Record>(&line) {
                Ok(r) => out.push(r),
                Err(e) => eprintln!("vilago: skipping unreadable memory line: {e}"),
            }
        }
        Ok(out)
    }

    /// What this instance may surface **in `here`** that matches `query`,
    /// best first, at most `limit` (#298).
    ///
    /// The filter runs in the harness, never in the model: ADR 0001 §8. Today
    /// it admits everything, because §5's invariant makes the check trivially
    /// satisfiable — but it is a real seam, not a stub, and it is the single
    /// place a restricted tier would land.
    ///
    /// **Words, not one substring.** The query is split into words of three
    /// characters or more, and a record scores one for each that appears in its
    /// text or its room's name. It was one lowercased substring, so *"rust
    /// deltachat"* matched only records holding those words adjacent and in
    /// that order, and every match came back, oldest first, with no bound.
    ///
    /// A query with no such word -- *"CI"*, *"PR"* -- is matched as one
    /// substring, as before; otherwise a two-letter query would match
    /// everything. An empty query matches everything. Best score first, then
    /// newest.
    pub fn recall(&self, here: &ConvId, query: &str, limit: usize) -> Result<Recalled> {
        self.recall_admitting(here, query, limit, |_| true)
    }

    /// [`Memory::recall`] over only the records `admit` passes (#299) -- for a
    /// requester who is not the owner, [`learned_in_front_of`]. Applied before
    /// ranking and bounding, so a record left out neither takes a place nor
    /// is counted in `more`.
    pub fn recall_admitting(
        &self,
        here: &ConvId,
        query: &str,
        limit: usize,
        admit: impl Fn(&Record) -> bool,
    ) -> Result<Recalled> {
        let q = query.trim().to_lowercase();
        let words = words(&q);
        let mut scored: Vec<(usize, Record)> = self
            .visible()?
            .into_iter()
            .filter(|r| disclosable(r, here))
            .filter(|r| admit(r))
            .filter_map(|r| {
                let hay = haystack(&r);
                let score = if q.is_empty() {
                    1
                } else if words.is_empty() {
                    usize::from(hay.contains(&q))
                } else {
                    words.iter().filter(|w| hay.contains(w.as_str())).count()
                };
                (score > 0).then_some((score, r))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.id.cmp(&a.1.id)));
        let more = scored.len().saturating_sub(limit);
        scored.truncate(limit);
        Ok(Recalled {
            records: scored.into_iter().map(|(_, r)| r).collect(),
            more,
        })
    }
}

/// How many records `recall` returns unless asked for fewer.
pub const RECALL_LIMIT: usize = 20;

/// What a query is matched against: the record's text and its room's name.
fn haystack(r: &Record) -> String {
    format!(
        "{} {}",
        r.text.to_lowercase(),
        r.provenance
            .conv_name
            .as_deref()
            .unwrap_or("")
            .to_lowercase()
    )
}

/// **What an envoy may keep** (#971 §4.3): nothing learned in a direct chat,
/// with its person or anyone else. Its `recall` and the memory pasted into its
/// turns leave such a record out, whoever asks.
pub fn kept_by_an_envoy(r: &Record) -> bool {
    !r.provenance.conv.is_direct()
}

/// **Whether a record may be put in front of the people in a conversation**
/// (#299): the crossing rule (`crate::crossing`) with the record's audience as
/// the `from` side -- everybody in `here` must have been present where it was
/// learned. `here` leaves the agent out, as the audience does.
///
/// A record whose audience is not known -- `audience_resolved: false`, which
/// is every record written before that field existed -- never passes: the
/// zero value is the restrictive one on purpose ([`Provenance`]). The owner's
/// `recall` still finds it.
pub fn learned_in_front_of(
    rec: &Record,
    here: &crate::crossing::People,
    registry: &crate::humans::Registry,
) -> bool {
    rec.provenance
        .known_audience()
        .is_some_and(|a| crate::crossing::may_cross(&crate::crossing::people_at(registry, a), here))
}

/// With this many records or fewer that may be shown in a conversation, an
/// answer turn there is sent every one it has not been sent yet (#299).
pub const PASTE_ALL_UP_TO: usize = 8;
/// Past that, it is sent the best matches for its message, at most this many.
pub const PASTE_TOP: usize = 5;
/// The most characters the records take, header included.
pub const PASTE_CHARS: usize = 1_500;
/// One record's text is clipped to this.
const PASTE_LINE: usize = 300;
/// The first line of the paste. It says the rest is reachable, so a model
/// shown five records does not read them as all it knows.
pub const PASTE_HEADER: &str = "[from your memory -- not all of it; recall searches the rest]";

/// Words a message uses whatever it is about. **Left out of the paste's
/// matching only**: the paste's query is a whole message, where "the" or
/// "what" would score every record, while `recall`'s query is words an agent
/// chose.
const COMMON: &[&str] = &[
    "about", "all", "and", "any", "are", "been", "but", "can", "could", "did", "does", "for",
    "from", "had", "has", "have", "hey", "how", "into", "its", "just", "not", "okay", "our", "out",
    "please", "should", "some", "than", "thank", "thanks", "that", "the", "their", "them", "then",
    "there", "these", "they", "this", "those", "was", "were", "what", "when", "where", "which",
    "who", "why", "will", "with", "would", "yes", "you", "your",
];

/// **Which records go in front of an answer turn** (#299).
///
/// `shown` is every record that may be shown in this conversation: visible,
/// disclosable and [`learned_in_front_of`] the people in it. `sent` is what
/// this answer conversation has already been sent; the text is stored and
/// replayed, so a record is sent once. If `shown` holds at most
/// [`PASTE_ALL_UP_TO`], every one not yet sent, oldest first. Otherwise the
/// [`PASTE_TOP`] best matches for `ask` not yet sent, scored as `recall`
/// scores, a score of at least one.
pub fn to_paste(
    shown: &[Record],
    ask: &str,
    sent: &std::collections::BTreeSet<u64>,
) -> Vec<Record> {
    let unsent = shown.iter().filter(|r| !sent.contains(&r.id));
    if shown.len() <= PASTE_ALL_UP_TO {
        return unsent.cloned().collect();
    }
    let words: Vec<String> = words(&ask.to_lowercase())
        .into_iter()
        .filter(|w| !COMMON.contains(&w.as_str()))
        .collect();
    let mut scored: Vec<(usize, &Record)> = unsent
        .map(|r| {
            let hay = haystack(r);
            (words.iter().filter(|w| hay.contains(w.as_str())).count(), r)
        })
        .filter(|(score, _)| *score >= 1)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.id.cmp(&a.1.id)));
    scored
        .into_iter()
        .take(PASTE_TOP)
        .map(|(_, r)| r.clone())
        .collect()
}

/// The paste as a turn reads it, and the ids it holds; `None` when there is
/// nothing to paste. Records past [`PASTE_CHARS`] are left out -- the header
/// says `recall` reaches the rest -- and are not among the ids, so a later
/// turn can still send them.
pub fn render_paste(records: &[Record], here: &ConvId) -> Option<(String, Vec<u64>)> {
    let mut out = format!("{PASTE_HEADER}\n");
    let mut ids = Vec::new();
    for r in records {
        let from = if r.provenance.conv == *here {
            "here".to_string()
        } else {
            format!(
                "your \"{}\" chat",
                r.provenance
                    .conv_name
                    .clone()
                    .unwrap_or_else(|| r.provenance.conv.to_string())
            )
        };
        let text = crate::text::one_line(&r.text, PASTE_LINE);
        // **A ring note's says so** (#1508), as its words in the chat do.
        let ring = if r.provenance.ring {
            format!(", {FROM_A_RING_NOTE}")
        } else {
            String::new()
        };
        let line = format!(
            "#{} ({from}, {}{ring}) {text}\n",
            r.id,
            day_of(&r.provenance.learned_at)
        );
        if !ids.is_empty() && out.chars().count() + line.chars().count() > PASTE_CHARS {
            break;
        }
        out.push_str(&line);
        ids.push(r.id);
    }
    (!ids.is_empty()).then_some((out, ids))
}

/// `learned_at` -- unix seconds, as a string -- as the local date.
fn day_of(learned_at: &str) -> String {
    use chrono::TimeZone as _;
    learned_at
        .parse::<i64>()
        .ok()
        .and_then(|s| chrono::Local.timestamp_opt(s, 0).single())
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| learned_at.chars().take(10).collect())
}

/// What [`Memory::recall`] found.
#[derive(Clone, Debug, PartialEq)]
pub struct Recalled {
    /// Best first.
    pub records: Vec<Record>,
    /// How many more matched past the limit. **Said out loud**, so a bounded
    /// answer is never read as everything the agent remembers.
    pub more: usize,
}

impl crate::jsonl::Seq for Record {
    fn seq(&self) -> u64 {
        self.id
    }
}

/// **Clear the text of every record a forget line takes back**, and of every
/// earlier version such a record replaced: forgetting a corrected fact must not
/// leave the version it corrected behind (#317).
fn remove_forgotten_text(all: &mut [Record]) {
    let replaced: std::collections::BTreeMap<u64, u64> = all
        .iter()
        .filter_map(|r| r.replaces.map(|old| (r.id, old)))
        .collect();
    let mut gone = std::collections::BTreeSet::new();
    for r in all.iter() {
        let mut next = r.forgets;
        // Following `replaces` back from what was forgotten. Ids only point
        // at earlier records, so this ends; the set stops a malformed file
        // with a cycle from looping.
        while let Some(id) = next {
            if !gone.insert(id) {
                break;
            }
            next = replaced.get(&id).copied();
        }
    }
    for r in all.iter_mut() {
        if gone.contains(&r.id) {
            r.text.clear();
        }
    }
}

/// Which records are no longer shown, and by which record: the id a forget
/// or a replacement names, mapped to the id of the line that did it.
fn hidden(all: &[Record]) -> std::collections::BTreeMap<u64, (u64, &'static str)> {
    let mut out = std::collections::BTreeMap::new();
    for r in all {
        if let Some(old) = r.forgets {
            out.insert(old, (r.id, "forgotten"));
        }
        if let Some(old) = r.replaces {
            out.insert(old, (r.id, "replaced"));
        }
    }
    out
}

/// Refuses, with the reason, unless `old` is a memory still shown.
fn still_shown(all: &[Record], old: u64) -> Result<()> {
    let Some(r) = all.iter().find(|r| r.id == old) else {
        anyhow::bail!("there is no memory #{old}");
    };
    if r.forgets.is_some() {
        anyhow::bail!("#{old} records a memory being forgotten; it is not a memory itself");
    }
    if let Some((by, how)) = hidden(all).get(&old) {
        anyhow::bail!(
            "#{old} was already {how} by #{by}{}",
            if *how == "replaced" {
                format!(" -- correct #{by} instead")
            } else {
                String::new()
            }
        );
    }
    Ok(())
}

/// A query's words: lowercase, split on anything not alphanumeric, three
/// characters or more, each once.
fn words(q: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in q.split(|c: char| !c.is_alphanumeric()) {
        if w.chars().count() >= 3 && !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
    }
    out
}

/// *An agent may say to a room anything its human could have said to that room.*
///
/// Under the v1 invariant every record was learned in a room the human was in,
/// so every record passes. Kept as a named function with its own test so the
/// rule has somewhere to live when the invariant is broken deliberately.
pub fn disclosable(_rec: &Record, _here: &ConvId) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_named(prefix: &str) -> PathBuf {
        crate::test_support::scratch(prefix)
    }

    fn tmp() -> PathBuf {
        tmp_named("vilagomem")
    }

    fn prov(conv: &str, who: &[&str]) -> Provenance {
        Provenance {
            conv: ConvId(conv.into()),
            conv_name: Some(conv.to_string()),
            audience: who.iter().map(|s| s.to_string()).collect(),
            audience_resolved: true,
            learned_at: "0".into(),
            ring: false,
        }
    }

    /// **The whole reason the flag exists.** Every record written before it did
    /// has no such field, and must come back as *unknown* rather than as a room
    /// that was empty -- including the ones whose audience is NOT empty, because
    /// the answer turn used to write the sender alone, which is one person and
    /// not the room.
    ///
    /// Without this, the first implementation of `disclosable` finds it returns
    /// nothing for the entire existing corpus and has an obvious wrong fix to
    /// hand -- `if audience.is_empty() { return true }` -- which would make
    /// every legacy record disclosable everywhere.
    #[test]
    fn a_record_written_before_the_flag_existed_reads_as_unknown() {
        let legacy_empty: Provenance =
            serde_json::from_str(r#"{"conv":"c1","audience":[],"learned_at":"0"}"#).unwrap();
        assert!(!legacy_empty.audience_resolved);
        assert!(
            legacy_empty.known_audience().is_none(),
            "an empty legacy audience is unknown, never a room with nobody in it"
        );

        let legacy_sender: Provenance =
            serde_json::from_str(r#"{"conv":"c1","audience":["yuki@x"],"learned_at":"0"}"#)
                .unwrap();
        assert!(
            legacy_sender.known_audience().is_none(),
            "a NON-empty legacy audience is the sender, not the room, and is \
             equally unknown -- this is the case a length check would miss"
        );
    }

    /// The other side of it: a room this agent is in with nobody else in it is
    /// a fact, and must not read as a failure to resolve.
    #[test]
    fn a_resolved_empty_room_is_known_and_empty() {
        let p = prov("c1", &[]);
        assert_eq!(p.known_audience(), Some(&[] as &[String]));
    }

    #[test]
    fn two_instances_of_one_definition_do_not_share_memory() {
        // ADR 0002 / n-way #62: the memories merge and nothing errors.
        let root = tmp();
        let yuki = Memory::open(&root, &InstanceKey::new("yuki", "j3")).unwrap();
        let sam = Memory::open(&root, &InstanceKey::new("sam", "j3")).unwrap();
        assert_ne!(yuki.path(), sam.path());
        yuki.remember("yuki's secret", prov("c1", &["yuki"]))
            .unwrap();
        assert!(
            sam.all().unwrap().is_empty(),
            "sam must not see yuki's memory"
        );
    }

    #[test]
    fn every_record_carries_provenance_when_written() {
        let root = tmp();
        let m = Memory::open(&root, &InstanceKey::new("yuki", "j2")).unwrap();
        let r = m
            .remember("the budget is 40k", prov("room1", &["yuki", "sam"]))
            .unwrap();
        assert_eq!(r.provenance.conv, ConvId("room1".into()));
        assert_eq!(r.provenance.audience, vec!["yuki", "sam"]);
        // And it survives the round trip, which is what makes it usable later.
        assert_eq!(m.all().unwrap()[0].provenance.audience.len(), 2);
    }

    #[test]
    fn recall_crosses_conversations_which_is_the_headline_feature() {
        // Learned in room1, surfaced in room2. Under the v1 invariant both are
        // rooms the human was in, so this is exactly what the product claims.
        let root = tmp();
        let m = Memory::open(&root, &InstanceKey::new("yuki", "j2")).unwrap();
        m.remember("the budget is 40k", prov("room1", &["yuki"]))
            .unwrap();
        let here = ConvId("room2".into());
        assert_eq!(
            m.recall(&here, "budget", RECALL_LIMIT)
                .unwrap()
                .records
                .len(),
            1
        );
    }

    #[test]
    fn recall_filters_by_needle() {
        let root = tmp();
        let m = Memory::open(&root, &InstanceKey::new("yuki", "j2")).unwrap();
        m.remember("apples", prov("c", &["yuki"])).unwrap();
        m.remember("oranges", prov("c", &["yuki"])).unwrap();
        let c = ConvId("c".into());
        assert_eq!(
            m.recall(&c, "apple", RECALL_LIMIT).unwrap().records.len(),
            1
        );
        assert_eq!(m.recall(&c, "", RECALL_LIMIT).unwrap().records.len(), 2);
    }

    #[test]
    fn the_disclosure_rule_has_a_home_even_though_v1_admits_everything() {
        // This test exists to fail loudly if `disclosable` is ever deleted as
        // "dead code". It is the seam a restricted tier lands in, and ADR 0001
        // R5 is explicit that the tier is NOT built speculatively -- which is
        // different from having nowhere to put it.
        let r = Record {
            replaces: None,
            forgets: None,
            id: 1,
            text: "x".into(),
            provenance: prov("elsewhere", &["yuki", "stranger"]),
        };
        assert!(disclosable(&r, &ConvId("here".into())));
    }
}

/// **`recall` ranks and bounds, and `remember` numbers under a lock** (#298).
#[cfg(test)]
mod recalling {
    use super::*;

    fn tmp() -> PathBuf {
        crate::test_support::scratch("vilagorecall")
    }

    fn mem() -> Memory {
        Memory::open(&tmp(), &InstanceKey::new("yuki", "j1")).unwrap()
    }

    fn prov(room: &str) -> Provenance {
        Provenance {
            conv: ConvId(room.into()),
            conv_name: Some(room.into()),
            audience: vec!["yuki@x".into()],
            audience_resolved: true,
            learned_at: "0".into(),
            ring: false,
        }
    }

    fn texts(r: &Recalled) -> Vec<&str> {
        r.records.iter().map(|r| r.text.as_str()).collect()
    }

    fn here() -> ConvId {
        ConvId("here".into())
    }

    /// The old substring needed the words adjacent and in order.
    #[test]
    fn words_match_in_any_order_and_apart() {
        let m = mem();
        m.remember("Yuki works in Rust on Delta Chat", prov("c"))
            .unwrap();
        m.remember("apples", prov("c")).unwrap();
        let r = m.recall(&here(), "delta rust", RECALL_LIMIT).unwrap();
        assert_eq!(texts(&r), vec!["Yuki works in Rust on Delta Chat"]);
    }

    #[test]
    fn more_words_matched_ranks_first_then_newest() {
        let m = mem();
        m.remember("rust only", prov("c")).unwrap();
        m.remember("rust and delta", prov("c")).unwrap();
        m.remember("rust again", prov("c")).unwrap();
        let r = m.recall(&here(), "delta rust", RECALL_LIMIT).unwrap();
        assert_eq!(texts(&r), vec!["rust and delta", "rust again", "rust only"]);
    }

    /// A query of short words would otherwise have no word left and match
    /// everything.
    #[test]
    fn a_query_of_short_words_is_matched_as_a_substring() {
        let m = mem();
        m.remember("CI is red on main", prov("c")).unwrap();
        m.remember("nothing relevant", prov("c")).unwrap();
        let r = m.recall(&here(), "CI", RECALL_LIMIT).unwrap();
        assert_eq!(texts(&r), vec!["CI is red on main"]);
    }

    #[test]
    fn the_room_a_memory_came_from_is_searched_too() {
        let m = mem();
        m.remember("staging uses port 5433", prov("Backlog"))
            .unwrap();
        let r = m.recall(&here(), "backlog", RECALL_LIMIT).unwrap();
        assert_eq!(r.records.len(), 1);
    }

    #[test]
    fn the_answer_is_bounded_and_says_how_many_more_matched() {
        let m = mem();
        for i in 1..=25 {
            m.remember(&format!("fact {i}"), prov("c")).unwrap();
        }
        let r = m.recall(&here(), "", RECALL_LIMIT).unwrap();
        assert_eq!(r.records.len(), RECALL_LIMIT);
        assert_eq!(r.more, 5);
        assert_eq!(r.records[0].text, "fact 25", "newest first");
    }

    #[test]
    fn nothing_matching_is_empty_not_everything() {
        let m = mem();
        m.remember("apples", prov("c")).unwrap();
        let r = m.recall(&here(), "oranges", RECALL_LIMIT).unwrap();
        assert!(r.records.is_empty());
        assert_eq!(r.more, 0);
    }

    /// **Two turns of one agent remember at once.** Conversations run
    /// concurrently, and the id used to be `all().len() + 1` read outside any
    /// lock.
    #[test]
    fn concurrent_remembers_get_distinct_ids() {
        let m = std::sync::Arc::new(mem());
        let handles: Vec<_> = (0..8)
            .map(|t| {
                let m = m.clone();
                std::thread::spawn(move || {
                    for i in 0..5 {
                        m.remember(&format!("t{t} n{i}"), prov("c")).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let mut ids: Vec<u64> = m.all().unwrap().iter().map(|r| r.id).collect();
        ids.sort_unstable();
        assert_eq!(ids, (1..=40).collect::<Vec<u64>>());
    }

    /// Ids continue from what an existing file holds, whichever code wrote it.
    #[test]
    fn ids_continue_after_records_already_on_disk() {
        let root = tmp();
        let key = InstanceKey::new("yuki", "j1");
        let m = Memory::open(&root, &key).unwrap();
        m.remember("one", prov("c")).unwrap();
        m.remember("two", prov("c")).unwrap();
        let again = Memory::open(&root, &key).unwrap();
        assert_eq!(again.remember("three", prov("c")).unwrap().id, 3);
    }
}

/// **A remembered fact can be corrected or taken back** (#300).
#[cfg(test)]
mod correcting {
    use super::*;

    fn tmp() -> PathBuf {
        crate::test_support::scratch("vilagoforget")
    }

    fn mem() -> Memory {
        Memory::open(&tmp(), &InstanceKey::new("yuki", "j1")).unwrap()
    }

    fn prov() -> Provenance {
        Provenance {
            conv: ConvId("c".into()),
            conv_name: Some("c".into()),
            audience: vec!["yuki@x".into()],
            audience_resolved: true,
            learned_at: "0".into(),
            ring: false,
        }
    }

    fn shown(m: &Memory) -> Vec<String> {
        m.visible().unwrap().into_iter().map(|r| r.text).collect()
    }

    fn found(m: &Memory, q: &str) -> Vec<String> {
        m.recall(&ConvId("c".into()), q, RECALL_LIMIT)
            .unwrap()
            .records
            .into_iter()
            .map(|r| r.text)
            .collect()
    }

    #[test]
    fn a_forgotten_record_is_no_longer_shown_and_keeps_its_id_not_its_text() {
        let m = mem();
        let old = m.remember("Yuki uses bash", prov()).unwrap();
        m.remember("Yuki likes tea", prov()).unwrap();
        m.forget(old.id, "wrong: it is fish", prov()).unwrap();
        assert_eq!(shown(&m), vec!["Yuki likes tea"]);
        assert!(
            found(&m, "bash").is_empty(),
            "recall must not find it either"
        );
        let all = m.all().unwrap();
        let kept = all.iter().find(|r| r.id == old.id).expect("its id is kept");
        assert_eq!(kept.text, "", "its text is not: {all:?}");
        assert_eq!(kept.provenance, prov(), "its provenance is kept");
    }

    /// **The text is gone from the disk** (#317), including every earlier
    /// version it replaced, and a record forgotten before this change is
    /// cleaned by the next forget. The forget lines stay.
    #[test]
    fn forgetting_removes_the_text_from_the_file() {
        let m = mem();
        let v1 = m.remember("passport 123456", prov()).unwrap();
        let v2 = m.supersede(v1.id, "passport 654321", prov()).unwrap();
        m.remember("Yuki likes tea", prov()).unwrap();
        // A record forgotten the old way: its text still in the file.
        let old = m.remember("old secret 777", prov()).unwrap();
        crate::jsonl::Appender::<Record>::new(m.path().to_path_buf())
            .append(|id| Record {
                id,
                text: "forgotten".into(),
                provenance: prov(),
                replaces: None,
                forgets: Some(old.id),
            })
            .unwrap();

        m.forget(v2.id, "no longer needed", prov()).unwrap();

        let raw = std::fs::read_to_string(m.path()).unwrap();
        for secret in ["123456", "654321", "777"] {
            assert!(!raw.contains(secret), "{secret} is still on disk: {raw}");
        }
        assert!(
            raw.contains("Yuki likes tea"),
            "the rest is untouched: {raw}"
        );
        let all = m.all().unwrap();
        for id in [v1.id, v2.id, old.id] {
            assert!(all.iter().any(|r| r.id == id), "#{id} keeps its place");
        }
        assert_eq!(
            all.iter().filter(|r| r.forgets.is_some()).count(),
            2,
            "both forget lines stay"
        );
        assert_eq!(shown(&m), vec!["Yuki likes tea"]);
    }

    /// A refused forget writes nothing -- the file is not even replaced.
    #[test]
    fn a_refused_forget_leaves_the_file_alone() {
        use std::os::unix::fs::MetadataExt;
        let m = mem();
        m.remember("a", prov()).unwrap();
        let before = std::fs::metadata(m.path()).unwrap().ino();
        assert!(m.forget(99, "", prov()).is_err());
        assert_eq!(std::fs::metadata(m.path()).unwrap().ino(), before);
        assert_eq!(m.all().unwrap().len(), 1);
    }

    /// The line of forgetting is not a memory, so it is never shown either.
    #[test]
    fn the_forget_line_itself_is_not_shown() {
        let m = mem();
        let old = m.remember("a", prov()).unwrap();
        m.forget(old.id, "it was wrong", prov()).unwrap();
        assert!(shown(&m).is_empty());
        assert!(found(&m, "wrong").is_empty());
    }

    #[test]
    fn a_correction_replaces_what_it_corrects() {
        let m = mem();
        let old = m.remember("Yuki uses bash", prov()).unwrap();
        let new = m.supersede(old.id, "Yuki uses fish", prov()).unwrap();
        assert_eq!(new.replaces, Some(old.id));
        assert_eq!(shown(&m), vec!["Yuki uses fish"]);
        assert_eq!(found(&m, "yuki uses"), vec!["Yuki uses fish"]);
    }

    #[test]
    fn a_memory_that_does_not_exist_is_refused_and_nothing_is_written() {
        let m = mem();
        m.remember("a", prov()).unwrap();
        let err = m.forget(9, "", prov()).unwrap_err().to_string();
        assert!(err.contains("no memory #9"), "{err}");
        let err = m.supersede(9, "b", prov()).unwrap_err().to_string();
        assert!(err.contains("no memory #9"), "{err}");
        assert_eq!(m.all().unwrap().len(), 1, "nothing was appended");
    }

    /// A chain of corrections is corrected at its newest link.
    #[test]
    fn a_record_already_replaced_is_refused_naming_the_newer_one() {
        let m = mem();
        let a = m.remember("v1", prov()).unwrap();
        let b = m.supersede(a.id, "v2", prov()).unwrap();
        let err = m.supersede(a.id, "v3", prov()).unwrap_err().to_string();
        assert!(
            err.contains(&format!("already replaced by #{}", b.id)),
            "{err}"
        );
        assert!(err.contains(&format!("correct #{} instead", b.id)), "{err}");
    }

    #[test]
    fn forgetting_twice_is_refused() {
        let m = mem();
        let a = m.remember("x", prov()).unwrap();
        m.forget(a.id, "", prov()).unwrap();
        let err = m.forget(a.id, "", prov()).unwrap_err().to_string();
        assert!(err.contains("already forgotten"), "{err}");
    }

    #[test]
    fn a_forget_line_cannot_itself_be_forgotten() {
        let m = mem();
        let a = m.remember("x", prov()).unwrap();
        let f = m.forget(a.id, "", prov()).unwrap();
        let err = m.forget(f.id, "", prov()).unwrap_err().to_string();
        assert!(err.contains("not a memory itself"), "{err}");
    }

    /// Every line written before these fields existed still reads, and a line
    /// written now carries neither field when it has no value -- absent, not
    /// `null`, which `serde(default)` would not cover.
    #[test]
    fn old_lines_read_unchanged_and_new_fields_are_written_absent() {
        let r: Record = serde_json::from_str(
            r#"{"id":1,"text":"t","provenance":{"conv":"c","audience":[],"learned_at":"0"}}"#,
        )
        .unwrap();
        assert_eq!((r.replaces, r.forgets), (None, None));
        assert!(!r.provenance.ring, "a line from before the mark is typed");
        let line = serde_json::to_string(&r).unwrap();
        assert!(
            !line.contains("replaces") && !line.contains("forgets") && !line.contains("ring"),
            "{line}"
        );
    }

    fn from_the_ring() -> Provenance {
        Provenance {
            ring: true,
            ..prov()
        }
    }

    /// **A ring note's memory keeps its mark on the disk** (#1508), and is
    /// shown and recalled like any other.
    #[test]
    fn a_ring_notes_memory_keeps_its_mark() {
        let m = mem();
        m.remember("parked at h5", from_the_ring()).unwrap();
        m.remember("Yuki uses fish", prov()).unwrap();
        let again: Vec<(String, bool)> = m
            .all()
            .unwrap()
            .into_iter()
            .map(|r| (r.text, r.provenance.ring))
            .collect();
        assert_eq!(
            again,
            vec![
                ("parked at h5".to_string(), true),
                ("Yuki uses fish".to_string(), false)
            ]
        );
        assert_eq!(found(&m, "parked"), vec!["parked at h5"]);
    }

    /// **A ring note replaces only what a ring note kept** (#1508): a typed
    /// memory replaced is a typed memory taken back, which is `forget`'s,
    /// and nothing is written. A typed message replaces either.
    #[test]
    fn a_ring_note_replaces_only_what_a_ring_note_kept() {
        let m = mem();
        let typed = m.remember("Team Snap renews in March", prov()).unwrap();
        let err = m
            .supersede(typed.id, "Team Snap renews in April", from_the_ring())
            .unwrap_err()
            .to_string();
        assert!(err.contains("can't replace it"), "{err}");
        assert!(err.contains("typed message"), "{err}");
        assert_eq!(m.all().unwrap().len(), 1, "nothing was appended");
        assert_eq!(shown(&m), vec!["Team Snap renews in March"]);

        let rung = m.remember("parked at h5", from_the_ring()).unwrap();
        let again = m
            .supersede(rung.id, "parked at h7", from_the_ring())
            .unwrap();
        assert!(again.provenance.ring);
        m.supersede(again.id, "parked at P3", prov()).unwrap();
        assert_eq!(shown(&m), vec!["Team Snap renews in March", "parked at P3"]);
    }
}

/// **What goes in front of an answer turn, and what `recall` shows a
/// requester who is not the owner** (#299).
#[cfg(test)]
mod pasting {
    use super::*;
    use crate::crossing::{people_at, People};
    use std::collections::BTreeSet;

    fn registry() -> crate::humans::Registry {
        crate::test_support::HumansBuilder::new()
            .person("yuki")
            .person("sam")
            .build()
    }

    fn people(addrs: &[&str]) -> People {
        let a: Vec<String> = addrs.iter().map(|s| s.to_string()).collect();
        people_at(&registry(), &a)
    }

    fn rec(id: u64, text: &str, conv: &str, audience: Option<&[&str]>) -> Record {
        Record {
            id,
            text: text.into(),
            provenance: Provenance {
                conv: ConvId(conv.into()),
                conv_name: Some(conv.into()),
                audience: audience
                    .unwrap_or_default()
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
                audience_resolved: audience.is_some(),
                learned_at: "1790000000".into(),
                ring: false,
            },
            replaces: None,
            forgets: None,
        }
    }

    /// **The crossing rule, with where it was learned as the `from` side.**
    #[test]
    fn a_record_crosses_only_to_people_who_were_there() {
        let r = registry();
        let yukis_chat = rec(
            1,
            "yuki's password manager is 1password",
            "d:yuki",
            Some(&["yuki@x"]),
        );
        let group = rec(2, "the launch is friday", "grp", Some(&["yuki@x", "sam@x"]));
        assert!(learned_in_front_of(&yukis_chat, &people(&["yuki@x"]), &r));
        assert!(
            !learned_in_front_of(&yukis_chat, &people(&["yuki@x", "sam@x"]), &r),
            "Sam was not in Yuki's 1:1"
        );
        assert!(learned_in_front_of(&group, &people(&["sam@x"]), &r));
        assert!(
            !learned_in_front_of(&group, &people(&["yuki@x", "friend@y"]), &r),
            "a stranger was not in the group"
        );
    }

    /// **An unknown audience never crosses** -- every record written before
    /// `audience_resolved` existed.
    #[test]
    fn a_record_whose_audience_is_unknown_never_crosses() {
        let legacy = rec(1, "something old", "d:yuki", None);
        assert!(!learned_in_front_of(
            &legacy,
            &people(&["yuki@x"]),
            &registry()
        ));
        assert!(!learned_in_front_of(&legacy, &People::new(), &registry()));
    }

    #[test]
    fn up_to_eight_every_one_not_yet_sent_is_pasted() {
        let shown: Vec<Record> = (1..=8)
            .map(|i| rec(i, &format!("fact {i}"), "d:yuki", Some(&["yuki@x"])))
            .collect();
        let first = to_paste(&shown, "hello", &BTreeSet::new());
        assert_eq!(first.len(), 8, "the ask does not matter at this size");
        let sent: BTreeSet<u64> = first.iter().map(|r| r.id).collect();
        assert!(
            to_paste(&shown, "hello", &sent).is_empty(),
            "the second turn: none"
        );
        let all_but_one: BTreeSet<u64> = (1..=7).collect();
        assert_eq!(
            to_paste(&shown, "hello", &all_but_one)
                .iter()
                .map(|r| r.id)
                .collect::<Vec<_>>(),
            vec![8]
        );
    }

    /// Past eight, the best five for the message, and never on a word every
    /// message uses.
    #[test]
    fn past_eight_the_best_matches_for_the_message() {
        let mut shown: Vec<Record> = (1..=10)
            .map(|i| {
                rec(
                    i,
                    &format!("the note number {i}"),
                    "d:yuki",
                    Some(&["yuki@x"]),
                )
            })
            .collect();
        shown.push(rec(
            11,
            "staging deploys need the vpn",
            "d:yuki",
            Some(&["yuki@x"]),
        ));
        shown.push(rec(
            12,
            "the staging url is staging.example",
            "d:yuki",
            Some(&["yuki@x"]),
        ));
        let got: Vec<u64> = to_paste(&shown, "what is the staging url?", &BTreeSet::new())
            .iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(
            got,
            vec![12, 11],
            "more words matched first; 'the' matches nothing"
        );
        assert!(to_paste(&shown, "what is the", &BTreeSet::new()).is_empty());
        let many: Vec<Record> = (1..=12)
            .map(|i| rec(i, &format!("staging fact {i}"), "d:yuki", Some(&["yuki@x"])))
            .collect();
        assert_eq!(
            to_paste(&many, "staging", &BTreeSet::new()).len(),
            PASTE_TOP
        );
    }

    #[test]
    fn it_says_where_each_came_from_and_is_bounded() {
        let here = ConvId("d:yuki".into());
        let (text, ids) = render_paste(
            &[
                rec(1, "yuki uses fish", "d:yuki", Some(&["yuki@x"])),
                rec(2, "the launch is friday", "grp", Some(&["yuki@x"])),
            ],
            &here,
        )
        .unwrap();
        assert!(text.starts_with(PASTE_HEADER), "{text}");
        assert!(text.contains("#1 (here, "), "{text}");
        assert!(text.contains("#2 (your \"grp\" chat, "), "{text}");
        assert!(!text.contains(FROM_A_RING_NOTE), "{text}");
        assert_eq!(ids, vec![1, 2]);

        // **A ring note's says so** (#1508), after its day.
        let mut rung = rec(3, "parked at h5", "d:yuki", Some(&["yuki@x"]));
        rung.provenance.ring = true;
        let (text, _) = render_paste(&[rung], &here).unwrap();
        assert!(text.contains(", from a ring note) parked at h5"), "{text}");

        let long: Vec<Record> = (1..=8)
            .map(|i| rec(i, &"x".repeat(400), "d:yuki", Some(&["yuki@x"])))
            .collect();
        let (text, ids) = render_paste(&long, &here).unwrap();
        assert!(
            text.chars().count() <= PASTE_CHARS,
            "{}",
            text.chars().count()
        );
        assert!(
            ids.len() < 8,
            "what did not fit is not counted as sent: {ids:?}"
        );
        assert!(render_paste(&[], &here).is_none());
    }

    /// `recall` for somebody other than the owner: the filter runs before the
    /// bound, so a withheld record neither takes a place nor is counted.
    #[test]
    fn recall_admitting_filters_before_it_bounds() {
        let root =
            crate::test_support::scratch_root().join(format!("vilagopaste-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let m = Memory::open(&root, &InstanceKey::new("yuki", "j2")).unwrap();
        for i in 0..3 {
            m.remember(
                &format!("private fact {i}"),
                rec(0, "", "d:yuki", Some(&["yuki@x"])).provenance,
            )
            .unwrap();
        }
        m.remember(
            "shared fact",
            rec(0, "", "grp", Some(&["yuki@x", "sam@x"])).provenance,
        )
        .unwrap();
        let here = people(&["sam@x"]);
        let r = registry();
        let got = m
            .recall_admitting(&ConvId("d:sam".into()), "fact", 1, |x| {
                learned_in_front_of(x, &here, &r)
            })
            .unwrap();
        assert_eq!(
            got.records
                .iter()
                .map(|x| x.text.as_str())
                .collect::<Vec<_>>(),
            vec!["shared fact"]
        );
        assert_eq!(got.more, 0, "the private ones are not counted");
    }
}
