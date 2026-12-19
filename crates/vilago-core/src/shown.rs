//! **What each of an agent's stored conversations has been sent** -- the shown
//! cursor (#295).
//!
//! Once an agent has a stored conversation in a room -- the routed history
//! file, or a CLI backend session it resumes -- an answer turn is sent the ask
//! and what came after it, and nothing sent what the room said between that
//! agent's previous answer and the ask. MEASURED 2026-09-24: seq 48 of j2's
//! 1:1, the first of a two-message burst, never reached its stored
//! conversation. This records, per conversation, the highest timeline `seq`
//! the agent's answer conversation has been sent, so the next answer turn can
//! be sent what came between. Design:
//! `docs/designs/2026-09-24-memory-and-awareness-lld.md` §3.
//!
//! One file per instance, `h/<human>/<agent>/shown.json`, keyed by the
//! conversation's slug: instance scope (ADR 0006), because it is a fact about
//! what THIS agent was sent.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// One conversation's entry.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    /// The highest timeline `seq` the stored conversation has been sent.
    pub seq: u64,
    /// When that turn's text was composed, unix seconds. **Cleared to `0` by a
    /// trim**: blocks sent before it may be among what the trim dropped, so a
    /// later turn that sends a block only when it is new must send it again.
    #[serde(default)]
    pub at: u64,
    /// Which stored conversation this describes -- `routed:main`,
    /// `claude:<handle>`, `codex:<handle>`. An entry for a different one says
    /// nothing about this one: the agent moved to another provider, or the CLI
    /// started a new backend session.
    #[serde(default)]
    pub conversation: String,
    /// When a trim last dropped entries from this stored conversation, unix
    /// seconds; `0` when none has. **What [`record`] reads to keep a trim**: a
    /// trim that lands while a turn is running -- the turn's own, or a work
    /// turn's in the same conversation -- used to be overwritten by that turn's
    /// `at` when it succeeded, so the next turn assumed blocks were still there
    /// that the trim may have dropped.
    #[serde(default)]
    pub trimmed_at: u64,
    /// **Which memory records this stored conversation has been sent** (#299),
    /// by id. The answer turn pastes only records not among them. Cleared by a
    /// trim and when the stored conversation changes. Written absent when empty.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub memory: BTreeSet<u64>,
}

/// The whole file: conversation slug → entry.
pub type ShownFile = BTreeMap<String, Shown>;

/// The file for one instance directory.
pub fn store(instance_dir: &Path) -> crate::json::Store<ShownFile> {
    crate::json::Store::new(instance_dir.join("shown.json"))
}

/// Where a catch-up starts: the entry's `seq`, **only when it describes this
/// stored conversation**. `None` means unknown -- no entry yet, or one written
/// for another conversation -- which is not the same as "nothing to send".
pub fn cursor(file: &ShownFile, conv_slug: &str, conversation: &str) -> Option<u64> {
    file.get(conv_slug)
        .filter(|e| e.conversation == conversation && e.seq > 0)
        .map(|e| e.seq)
}

/// Records an answer turn that ended `ok`.
///
/// `seq` is the highest `seq` in the tail its text was built from, never a tip
/// read separately: the chorus reads a tip before each agent's turn, and a tip
/// can hold events the text did not (n-way #571's rule). Within one stored
/// conversation it never moves back; a different stored conversation starts
/// from this turn.
pub fn record(file: &mut ShownFile, conv_slug: &str, seq: u64, at: u64, conversation: &str) {
    let e = file.entry(conv_slug.to_string()).or_default();
    if e.conversation == conversation {
        e.seq = e.seq.max(seq);
    } else {
        e.seq = seq;
        e.conversation = conversation.to_string();
        e.memory.clear();
        e.trimmed_at = 0;
    }
    // **A trim at or after this turn's text was composed stands.** What that
    // text sent only because it was new -- the awareness block's changed
    // conversations -- assumed earlier blocks were still in the conversation,
    // and the trim may have dropped them; `at` stays `0`, so the next turn
    // sends everything again.
    e.at = if trimmed_since(e, at) { 0 } else { at };
}

/// Records the memory records an answer turn pasted, once it succeeded
/// (#299). Call after [`record`] for the same turn.
///
/// `fresh` is a turn whose stored conversation held nothing before it: what an
/// earlier conversation was sent is then not in this one, so exactly this
/// turn's records are. Otherwise they are added: a trim cleared what was
/// recorded before it ([`trimmed`]), so what is added after one is only what
/// was pasted in messages the trim did not drop.
pub fn record_memory(file: &mut ShownFile, conv_slug: &str, pasted: &[u64], fresh: bool) {
    let Some(e) = file.get_mut(conv_slug) else {
        return;
    };
    if fresh {
        e.memory = pasted.iter().copied().collect();
    } else {
        e.memory.extend(pasted.iter().copied());
    }
}

/// The memory records this stored conversation has been sent -- **only when
/// the entry describes it**, like [`cursor`].
pub fn sent_memory(file: &ShownFile, conv_slug: &str, conversation: &str) -> BTreeSet<u64> {
    file.get(conv_slug)
        .filter(|e| e.conversation == conversation)
        .map(|e| e.memory.clone())
        .unwrap_or_default()
}

fn trimmed_since(e: &Shown, at: u64) -> bool {
    e.trimmed_at != 0 && e.trimmed_at >= at
}

/// A trim dropped entries from this stored conversation at `now`. `seq` is
/// kept -- the room's messages it covers are still in the timeline and
/// `search_room` reaches them -- and `at` and the memory records sent are
/// cleared.
pub fn trimmed(file: &mut ShownFile, conv_slug: &str, now: u64) {
    if let Some(e) = file.get_mut(conv_slug) {
        e.at = 0;
        e.memory.clear();
        e.trimmed_at = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_entry_is_unknown_not_zero() {
        assert_eq!(cursor(&ShownFile::new(), "room", "routed:main"), None);
    }

    #[test]
    fn an_entry_for_this_conversation_is_where_the_catch_up_starts() {
        let mut f = ShownFile::new();
        record(&mut f, "room", 48, 1_000, "routed:main");
        assert_eq!(cursor(&f, "room", "routed:main"), Some(48));
        assert_eq!(cursor(&f, "other-room", "routed:main"), None);
    }

    /// The agent moved from a routed provider to Claude, or the CLI started a
    /// new backend session: the old entry says nothing about the new one.
    #[test]
    fn an_entry_for_another_stored_conversation_is_treated_as_none() {
        let mut f = ShownFile::new();
        record(&mut f, "room", 48, 1_000, "routed:main");
        assert_eq!(cursor(&f, "room", "claude:abc"), None);
    }

    #[test]
    fn within_one_conversation_the_cursor_never_moves_back() {
        let mut f = ShownFile::new();
        record(&mut f, "room", 50, 1, "claude:abc");
        record(&mut f, "room", 40, 2, "claude:abc");
        assert_eq!(f["room"].seq, 50);
        assert_eq!(f["room"].at, 2, "the time is the latest turn's");
    }

    #[test]
    fn a_new_stored_conversation_starts_from_its_first_turn() {
        let mut f = ShownFile::new();
        record(&mut f, "room", 90, 1, "claude:old");
        record(&mut f, "room", 60, 2, "claude:new");
        assert_eq!(cursor(&f, "room", "claude:new"), Some(60));
    }

    #[test]
    fn a_trim_clears_the_time_and_keeps_the_seq() {
        let mut f = ShownFile::new();
        record(&mut f, "room", 48, 1_000, "routed:main");
        record_memory(&mut f, "room", &[3], false);
        trimmed(&mut f, "room", 1_100);
        assert_eq!(f["room"].seq, 48);
        assert_eq!(f["room"].at, 0);
        assert!(f["room"].memory.is_empty(), "what was pasted may be gone");
        assert_eq!(cursor(&f, "room", "routed:main"), Some(48));
    }

    /// **A trim while a turn was running survives that turn succeeding.** The
    /// turn was composed at 1,000; its own retry, or a work turn in the same
    /// conversation, trimmed at 1,005; it succeeded at 1,010. Its `at` would
    /// have said everything before 1,000 was still there.
    #[test]
    fn a_trim_during_a_turn_is_not_overwritten_when_it_succeeds() {
        let mut f = ShownFile::new();
        record(&mut f, "room", 40, 900, "routed:main");
        record_memory(&mut f, "room", &[1, 2], false);
        trimmed(&mut f, "room", 1_005);
        record(&mut f, "room", 48, 1_000, "routed:main");
        record_memory(&mut f, "room", &[5], false);
        assert_eq!(f["room"].at, 0, "the next turn sends everything again");
        assert_eq!(
            f["room"].memory,
            [5].into_iter().collect(),
            "only this turn's own paste is known to be there"
        );

        // The turn after that is composed after the trim, and records normally.
        record(&mut f, "room", 50, 1_100, "routed:main");
        record_memory(&mut f, "room", &[6], false);
        assert_eq!(f["room"].at, 1_100);
        assert_eq!(f["room"].memory, [5, 6].into_iter().collect());
    }

    /// **What was pasted after a trim is kept, whichever turn records first.**
    /// B was composed after the trim and recorded first; A was composed before
    /// it and recorded last. Both pasted into messages the trim did not drop.
    #[test]
    fn pastes_after_a_trim_are_kept_whichever_turn_records_first() {
        let mut f = ShownFile::new();
        record(&mut f, "room", 40, 900, "routed:main");
        record_memory(&mut f, "room", &[1], false);
        trimmed(&mut f, "room", 1_005);
        record(&mut f, "room", 50, 1_010, "routed:main");
        record_memory(&mut f, "room", &[7], false);
        record(&mut f, "room", 48, 1_000, "routed:main");
        record_memory(&mut f, "room", &[5], false);
        assert_eq!(f["room"].memory, [5, 7].into_iter().collect());
    }

    /// What an answer conversation was sent of memory accumulates; a fresh one,
    /// or another stored conversation, starts from its own.
    #[test]
    fn memory_sent_is_per_stored_conversation() {
        let mut f = ShownFile::new();
        record(&mut f, "room", 10, 100, "routed:main");
        record_memory(&mut f, "room", &[1], false);
        record(&mut f, "room", 11, 200, "routed:main");
        record_memory(&mut f, "room", &[2], false);
        assert_eq!(sent_memory(&f, "room", "routed:main"), [1, 2].into());
        assert!(sent_memory(&f, "room", "claude:abc").is_empty());

        record(&mut f, "room", 12, 300, "routed:main");
        record_memory(&mut f, "room", &[4], true);
        assert_eq!(sent_memory(&f, "room", "routed:main"), [4].into(), "fresh");

        record(&mut f, "room", 13, 400, "claude:abc");
        assert!(sent_memory(&f, "room", "claude:abc").is_empty());
    }

    /// Fields added later read as their defaults on an entry written before
    /// them, and are written absent rather than null.
    #[test]
    fn an_entry_without_the_newer_fields_still_reads() {
        let f: ShownFile = serde_json::from_str(r#"{"room":{"seq":7}}"#).unwrap();
        assert_eq!(f["room"].seq, 7);
        assert_eq!(f["room"].conversation, "");
        assert_eq!(cursor(&f, "room", ""), Some(7));
    }
}
