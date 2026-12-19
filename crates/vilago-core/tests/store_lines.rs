//! **Every store reads back the lines in `tests/stores/`** (#676).
//!
//! Each file there holds lines in the shapes one store writes: at least one
//! line of every kind of record the store holds, with the optional fields set,
//! and lines in the older shapes the source still reads (a field added later
//! with `#[serde(default)]` is absent from them). See `tests/stores/README.md`.
//!
//! Each line must:
//! - **parse as the store's record.** A line that does not is one
//!   `jsonl::read_file` skips, and the record is lost to every reader;
//! - **write back everything it held.** The record is serialised again and
//!   every field the line had must still be there, with the value it had. A
//!   field that was renamed, or whose type changed under `#[serde(default)]`,
//!   comes back missing or as its default -- and is lost at the next rewrite.
//!
//! And each file must hold a line of every kind the store's enum has today.
//! The list of kinds is serde's own: the error it gives for a kind it does not
//! know names every kind it does, so a kind added to the enum fails here until
//! a line of it is added.

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::PathBuf;
use vilago_core::{
    actions, agentcards, callrequests, claudelogins, edits, event, groupjoins, grouprequests,
    history, icons, installs, invites, keycards, memory, outbox, proposals, provision, schedule,
    task, toolupdates, workasks,
};

/// The files the tests below read: every file in `tests/stores/` but the
/// README.
const STORES: [&str; 20] = [
    "actions.jsonl",
    "agentcards.jsonl",
    "calls.jsonl",
    "claudelogins.jsonl",
    "edits.jsonl",
    "groupjoins.jsonl",
    "grouprequests.jsonl",
    "history.jsonl",
    "icons.jsonl",
    "installs.jsonl",
    "invites.jsonl",
    "keycards.jsonl",
    "memory.jsonl",
    "outbox.jsonl",
    "provision.jsonl",
    "schedules.jsonl",
    "tasks.jsonl",
    "timeline.jsonl",
    "tool-updates.jsonl",
    "workasks.jsonl",
];

fn stores() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/stores")
}

/// The non-blank lines of `file`, with their line numbers.
fn lines(file: &str) -> Vec<(usize, String)> {
    let path = stores().join(file);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(i, l)| (i + 1, l.to_string()))
        .collect()
}

/// The first thing `had` holds that `back` does not: a key that is gone, or a
/// value that differs. `None` when everything in `had` is in `back`.
fn lost(had: &Value, back: &Value, at: &str) -> Option<String> {
    match (had, back) {
        (Value::Object(h), Value::Object(b)) => h.iter().find_map(|(k, v)| match b.get(k) {
            // A null that comes back absent held nothing: an `Option` read as
            // `None` and skipped when written. A null a field cannot hold
            // fails to parse, above.
            None if v.is_null() => None,
            None => Some(format!("{at}.{k} is gone")),
            Some(w) => lost(v, w, &format!("{at}.{k}")),
        }),
        (Value::Array(h), Value::Array(b)) if h.len() == b.len() => h
            .iter()
            .zip(b)
            .enumerate()
            .find_map(|(i, (v, w))| lost(v, w, &format!("{at}[{i}]"))),
        _ => (had != back).then(|| format!("{at} was {had}, is {back}")),
    }
}

/// Every line of `file` parses as `T` and writes back what it held. The lines,
/// as JSON, for [`covers`].
fn reads_back<T: DeserializeOwned + Serialize>(file: &str) -> Vec<Value> {
    let all = lines(file);
    assert!(!all.is_empty(), "{file} has no lines");
    all.into_iter()
        .map(|(n, line)| {
            let had: Value = serde_json::from_str(&line)
                .unwrap_or_else(|e| panic!("{file}:{n} is not JSON: {e}"));
            let rec: T = serde_json::from_str(&line).unwrap_or_else(|e| {
                panic!(
                    "{file}:{n} does not read as the store's record, so it would be skipped: {e}"
                )
            });
            let back = serde_json::to_value(&rec).unwrap();
            if let Some(what) = lost(&had, &back, "") {
                panic!("{file}:{n} loses what it held when written back: {what}");
            }
            had
        })
        .collect()
}

/// The kinds `E` has under its tag field `tag`, as serde names them when it
/// refuses a kind it does not know.
fn kinds<E: DeserializeOwned>(tag: &str) -> Vec<String> {
    let mut unknown = serde_json::Map::new();
    unknown.insert(tag.into(), "\u{1}".into());
    let err = serde_json::from_value::<E>(Value::Object(unknown))
        .err()
        .expect("no enum has a kind named \\u{1}")
        .to_string();
    // "unknown variant `\u{1}`, expected one of `a`, `b`": every other piece
    // between backticks is a name, and the first is the unknown one.
    let names: Vec<String> = err
        .split('`')
        .skip(1)
        .step_by(2)
        .skip(1)
        .map(String::from)
        .collect();
    assert!(
        names.len() > 1,
        "serde's refusal no longer lists the kinds as this reads it: {err}"
    );
    names
}

/// `lines` hold a line of each of `kinds`, read at `path` in each line.
fn covers(file: &str, lines: &[Value], path: &[&str], kinds: Vec<String>) {
    let seen: BTreeSet<&str> = lines
        .iter()
        .filter_map(|v| path.iter().try_fold(v, |v, k| v.get(k))?.as_str())
        .collect();
    let missing: Vec<&String> = kinds
        .iter()
        .filter(|k| !seen.contains(k.as_str()))
        .collect();
    assert!(missing.is_empty(), "{file} has no line of kind {missing:?}");
}

/// A proposal store: each line an `Entry<K>`, its kind under `kind`.
fn proposal_store<K: DeserializeOwned + Serialize>(file: &str) {
    let lines = reads_back::<proposals::Entry<K>>(file);
    covers(file, &lines, &["kind"], kinds::<K>("kind"));
}

/// **Every file here is read by a test below**, so a store's lines cannot sit
/// here unchecked.
#[test]
fn every_file_here_is_read() {
    let mut here: Vec<String> = std::fs::read_dir(stores())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != "README.md")
        .collect();
    here.sort();
    assert_eq!(here, STORES);
}

#[test]
fn the_timeline() {
    let lines = reads_back::<event::Event>("timeline.jsonl");
    covers(
        "timeline.jsonl",
        &lines,
        &["kind"],
        kinds::<event::EventKind>("kind"),
    );
}

#[test]
fn the_board() {
    let lines = reads_back::<task::Transition>("tasks.jsonl");
    covers(
        "tasks.jsonl",
        &lines,
        &["act", "act"],
        kinds::<task::TaskAct>("act"),
    );
}

#[test]
fn the_schedules() {
    let lines = reads_back::<schedule::ScheduleAct>("schedules.jsonl");
    covers(
        "schedules.jsonl",
        &lines,
        &["act"],
        kinds::<schedule::ScheduleAct>("act"),
    );
}

#[test]
fn the_outbox() {
    let lines = reads_back::<outbox::Entry>("outbox.jsonl");
    covers(
        "outbox.jsonl",
        &lines,
        &["kind"],
        kinds::<outbox::Kind>("kind"),
    );
}

/// The nightly tool update's record (#808).
#[test]
fn the_tool_updates() {
    let lines = reads_back::<toolupdates::Entry>("tool-updates.jsonl");
    covers(
        "tool-updates.jsonl",
        &lines,
        &["kind"],
        kinds::<toolupdates::Kind>("kind"),
    );
}

#[test]
fn the_icon_requests() {
    let lines = reads_back::<icons::Line>("icons.jsonl");
    covers(
        "icons.jsonl",
        &lines,
        &["event"],
        kinds::<icons::Line>("event"),
    );
}

#[test]
fn the_agent_card_requests() {
    let lines = reads_back::<agentcards::Line>("agentcards.jsonl");
    covers(
        "agentcards.jsonl",
        &lines,
        &["event"],
        kinds::<agentcards::Line>("event"),
    );
}

/// **The calls agents asked to place** (#935): requested, claimed, placed
/// or refused.
#[test]
fn the_call_requests() {
    let lines = reads_back::<callrequests::Line>("calls.jsonl");
    covers(
        "calls.jsonl",
        &lines,
        &["event"],
        kinds::<callrequests::Line>("event"),
    );
}

#[test]
fn the_claude_login_requests() {
    let lines = reads_back::<claudelogins::Line>("claudelogins.jsonl");
    covers(
        "claudelogins.jsonl",
        &lines,
        &["event"],
        kinds::<claudelogins::Line>("event"),
    );
}

#[test]
fn the_group_requests() {
    let lines = reads_back::<grouprequests::Line>("grouprequests.jsonl");
    covers(
        "grouprequests.jsonl",
        &lines,
        &["event"],
        kinds::<grouprequests::Line>("event"),
    );
}

#[test]
fn the_key_card_requests() {
    let lines = reads_back::<keycards::Line>("keycards.jsonl");
    covers(
        "keycards.jsonl",
        &lines,
        &["event"],
        kinds::<keycards::Line>("event"),
    );
}

#[test]
fn the_proposal_stores() {
    proposal_store::<installs::Kind>("installs.jsonl");
    proposal_store::<provision::Kind>("provision.jsonl");
    proposal_store::<edits::Kind>("edits.jsonl");
    proposal_store::<actions::Kind>("actions.jsonl");
    proposal_store::<invites::Kind>("invites.jsonl");
    proposal_store::<groupjoins::Kind>("groupjoins.jsonl");
    proposal_store::<workasks::Kind>("workasks.jsonl");
}

/// A routed agent's conversation: one record type, so no kinds to cover.
#[test]
fn a_routed_conversation() {
    reads_back::<history::Entry>("history.jsonl");
}

/// An agent's memories: one record type, so no kinds to cover.
#[test]
fn the_memories() {
    reads_back::<memory::Record>("memory.jsonl");
}
