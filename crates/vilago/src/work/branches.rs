//! **Trunk, fork and fold** (#2256 PR 3; D4 of
//! `docs/designs/2026-12-20-several-work-turns.md`): which CLI session a
//! work turn gets when another turn of its agent is working in its chat.
//!
//! **The trunk** is the chat's `|work` session for the agent, as before. **A
//! branch** is `|work#<row>`, stored beside it in `sessions.json`, one per row
//! that forked.
//!
//! **Which one a work turn gets** ([`choose`]):
//! 1. **its row's branch**, when an earlier turn of the row forked: a stat
//!    pause and its resume, a ceiling carry-on and an answered wait resume
//!    the row's own thread;
//! 2. **the trunk**, when the try-take on it wins, exactly as before;
//! 3. **a fork of the trunk's latest point**, kept as the row's branch.
//!    Claude forks with `--resume <trunk> --fork-session`, and Codex with
//!    `codex exec fork <trunk>`. With no trunk yet, or when the fork fails, the
//!    branch starts as any new session does, seeded from the chat.
//!
//! **The try-take is a claim, not a look** (`SessionInUse::try_take`): a
//! second taker of the trunk doesn't wait, it forks. So no session ever has
//! two turns on it (#239), and a test that sees two still fails
//! (`slots::broke`).
//!
//! **The fold.** When a row that ran on a branch ends, its outcome goes in
//! its chat's fold list for the agent, under the list's lock ([`fold`]), and
//! its branch session is dropped. The next turn on the trunk takes the list
//! and is told it in one harness note ([`take_folded`], [`folded_note`]): at
//! most [`FOLD_SHOWN`] rows, then how many more. No model turn is spent on
//! it.
//!
//! **Dormant at `"per-chat"`**: one work turn per agent and chat, so the
//! trunk is always free and nothing forks. It's tested at `"slots"`.
//!
//! **Routed agents keep `History` `main`**: a routed turn has no session
//! here. It reads `main` at its start and appends its whole exchange at its
//! end, which is its fork and its fold.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use vilago_core::json;
use vilago_core::{InstanceKey, TaskId};

use super::SessionInUse;
use crate::claude_code::sessions;
use crate::turn_types::Phase;

/// **The most rows a fold note names** (D4); past that, how many more.
pub(crate) const FOLD_SHOWN: usize = 10;

/// **The most of a row's note a fold carries**, as a task's note is.
pub(crate) const FOLD_NOTE: usize = 500;

/// **A row's branch of `trunk`**: `<trunk>#<row>`.
pub(crate) fn branch_key(trunk: &str, row: &TaskId) -> String {
    format!("{trunk}#{}", row.0)
}

/// **Where a work turn's session sits** (D4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Seat {
    /// The chat's `|work` session, or any phase's own: as before.
    Trunk,
    /// Its row's branch, forked by an earlier turn of the row.
    Branch,
    /// A new branch, forked now from the trunk's latest point.
    Fork,
}

/// **The session a turn takes**, held for the turn: its key, its seat, and
/// the claim on it.
pub(crate) struct Chosen {
    pub(crate) skey: String,
    /// The chat's trunk, which a branch folds into.
    pub(crate) trunk: String,
    pub(crate) seat: Seat,
    pub(crate) mark: SessionInUse,
}

/// **Which session a turn on `trunk` takes** (D4): its row's branch, the
/// trunk if the try-take wins, or a fork. Only a work turn branches. Every
/// other phase takes its own session as before, and two of those at once
/// are still the broken rule they were.
pub(crate) fn choose(home: &Path, trunk: &str, phase: &Phase) -> Chosen {
    let Some(row) = phase.task() else {
        return Chosen {
            mark: SessionInUse::mark(home, trunk),
            skey: trunk.to_string(),
            trunk: trunk.to_string(),
            seat: Seat::Trunk,
        };
    };
    let branch = branch_key(trunk, row);
    let (skey, seat, mark) = if sessions(home).load().by_key.contains_key(&branch) {
        let mark = SessionInUse::mark(home, &branch);
        (branch, Seat::Branch, mark)
    } else if let Some(mark) = SessionInUse::try_take(home, trunk) {
        (trunk.to_string(), Seat::Trunk, mark)
    } else {
        let mark = SessionInUse::mark(home, &branch);
        (branch, Seat::Fork, mark)
    };
    Chosen {
        skey,
        trunk: trunk.to_string(),
        seat,
        mark,
    }
}

/// **A row that ran beside the trunk, as its chat's next trunk turn is
/// told it**: its outcome when it ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Folded {
    pub(crate) id: TaskId,
    pub(crate) title: String,
    /// `closed`, `failed`, `declined` or `cancelled`; or `moved`, when it
    /// was given to somebody else.
    pub(crate) state: String,
    /// Its last note, at most [`FOLD_NOTE`] characters.
    #[serde(default)]
    pub(crate) note: Option<String>,
    #[serde(default)]
    pub(crate) links: Vec<String>,
    #[serde(default)]
    pub(crate) files: Vec<String>,
}

/// **Each trunk's fold list**, by its session key: the rows that ended on a
/// branch since its last turn.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Folds {
    #[serde(default)]
    pub(crate) by_trunk: BTreeMap<String, Vec<Folded>>,
    /// **Where each trunk's latest turn began** (j2's review of #2288, 1):
    /// the last `seq` its tail held. A fork is sent the chat's lines after
    /// it, which the trunk's session doesn't hold.
    #[serde(default)]
    pub(crate) began: BTreeMap<String, u64>,
}

/// The install's fold lists.
pub(crate) fn folds(home: &Path) -> json::Store<Folds> {
    json::Store::new(home.join("folds.json"))
}

/// **Fold `row` into `trunk`'s list** (D4), once its row has ended, or once
/// it's no longer `me`'s: its outcome goes on the list, under the list's
/// lock, and its branch session is dropped. A row that's still live and
/// still `me`'s, or already on the list, is left be.
///
/// **A moved row folds as `moved`** (j2's review of #2288, 2): it's still
/// open, for its new holder, so it never ends here, and its branch would
/// stay in `sessions.json` for good.
pub(crate) fn fold(home: &Path, trunk: &str, row: &vilago_core::Row, me: &InstanceKey) {
    let mine = matches!(&row.addressee, vilago_core::Party::Agent { instance } if instance == me);
    let state = if row.state.is_terminal() {
        format!("{:?}", row.state).to_lowercase()
    } else if !mine {
        "moved".to_string()
    } else {
        return;
    };
    let folded = Folded {
        id: row.id.clone(),
        title: row.headline().to_string(),
        state,
        note: row
            .outcome_note
            .as_deref()
            .map(|n| n.chars().take(FOLD_NOTE).collect()),
        links: row.links.clone(),
        files: row.produced.clone(),
    };
    if let Err(e) = folds(home).update(|f| {
        let list = f.by_trunk.entry(trunk.to_string()).or_default();
        if !list.iter().any(|x| x.id == folded.id) {
            list.push(folded);
        }
    }) {
        eprintln!("vilago: a row's outcome couldn't be kept for its chat's next turn: {e:#}");
    }
    let branch = branch_key(trunk, &row.id);
    if let Err(e) = sessions(home).update(|s| {
        s.by_key.remove(&branch);
        s.cli_by_key.remove(&branch);
        s.tools_by_key.remove(&branch);
        s.prints_by_key.remove(&branch);
    }) {
        eprintln!("vilago: an ended row's session couldn't be dropped: {e:#}");
    }
}

/// **A trunk's turn begins** at `seq`, the last its tail held.
pub(crate) fn trunk_begins(home: &Path, trunk: &str, seq: Option<u64>) {
    let Some(seq) = seq else {
        return;
    };
    if let Err(e) = folds(home).update(|f| {
        f.began.insert(trunk.to_string(), seq);
    }) {
        eprintln!("vilago: where a chat's work began couldn't be kept: {e:#}");
    }
}

/// **Where `trunk`'s latest turn began**, if one has.
pub(crate) fn trunk_began(home: &Path, trunk: &str) -> Option<u64> {
    folds(home).load().began.get(trunk).copied()
}

/// **Fold every ended row still on a branch of `trunk`**: one that ended
/// outside its own turn, cancelled by its person or moved, is folded when
/// its chat's trunk next runs.
pub(crate) fn fold_ended(home: &Path, trunk: &str, me: &InstanceKey) {
    let prefix = format!("{trunk}#");
    let rows: Vec<TaskId> = sessions(home)
        .load()
        .by_key
        .keys()
        .filter_map(|k| k.strip_prefix(&prefix))
        .map(|r| TaskId(r.to_string()))
        .collect();
    if rows.is_empty() {
        return;
    }
    let Some(all) = swept(home) else {
        return;
    };
    for row in all.iter().filter(|r| rows.contains(&r.id)) {
        fold(home, trunk, row, me);
    }
}

/// **The row a branch's turn was on, as it is now** (`Sweep::Fold`): to
/// fold it if it ended.
pub(crate) fn row_of(home: &Path, id: &TaskId) -> Option<vilago_core::Row> {
    swept(home)?.into_iter().find(|r| &r.id == id)
}

/// Every row, read for the fold (#1022: the raw readers are test-only).
fn swept(home: &Path) -> Option<Vec<vilago_core::Row>> {
    vilago_core::Tasks::open(home)
        .and_then(|t| t.sweep(vilago_core::Sweep::Fold))
        .map(|s| s.rows)
        .map_err(|e| eprintln!("vilago: the board couldn't be read for a fold: {e:#}"))
        .ok()
}

/// **The trunk's fold list, taken** (D4): emptied under its lock, so it's
/// said once, to the turn that took it.
pub(crate) fn take_folded(home: &Path, trunk: &str) -> Vec<Folded> {
    folds(home)
        .update(|f| f.by_trunk.remove(trunk).unwrap_or_default())
        .unwrap_or_else(|e| {
            eprintln!("vilago: a chat's fold list couldn't be read: {e:#}");
            Vec::new()
        })
}

/// **What a trunk turn is told of the rows that ran beside it** (D4), or
/// `None` when none did. At most [`FOLD_SHOWN`], then how many more.
pub(crate) fn folded_note(list: &[Folded]) -> Option<String> {
    if list.is_empty() {
        return None;
    }
    let mut out = String::from("While you worked here, these ran beside you on their own:");
    for f in list.iter().take(FOLD_SHOWN) {
        out.push_str(&format!("\n- {} \"{}\" {}", f.id.0, f.title, f.state));
        if let Some(n) = f.note.as_deref().filter(|n| !n.trim().is_empty()) {
            out.push_str(&format!(": \"{}\"", n.trim()));
        }
        let made: Vec<&str> = f
            .links
            .iter()
            .chain(f.files.iter())
            .map(String::as_str)
            .collect();
        if !made.is_empty() {
            out.push_str(&format!(" ({})", made.join(", ")));
        }
    }
    if list.len() > FOLD_SHOWN {
        out.push_str(&format!(
            "\nand {} more: see the board.",
            list.len() - FOLD_SHOWN
        ));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folded(n: usize) -> Folded {
        Folded {
            id: TaskId(format!("t{n}")),
            title: format!("row {n}"),
            state: "closed".into(),
            note: Some(format!("did {n}")),
            links: Vec::new(),
            files: Vec::new(),
        }
    }

    /// **At most ten rows, then how many more** (D4).
    #[test]
    fn a_fold_note_names_ten_rows_and_counts_the_rest() {
        let list: Vec<Folded> = (1..=11).map(folded).collect();
        let note = folded_note(&list).unwrap();
        assert!(note.starts_with("While you worked here, these ran beside you on their own:"));
        assert!(note.contains("- t1 \"row 1\" closed: \"did 1\""), "{note}");
        assert!(note.contains("- t10 \"row 10\" closed"), "{note}");
        assert!(!note.contains("t11"), "{note}");
        assert!(note.ends_with("\nand 1 more: see the board."), "{note}");
        assert_eq!(folded_note(&[]), None);
    }

    /// **What it made is named**, links before files.
    #[test]
    fn a_fold_names_what_the_row_made() {
        let mut f = folded(2);
        f.state = "failed".into();
        f.links = vec!["https://example.org/pr/1".into()];
        f.files = vec!["docs/a.md".into()];
        assert_eq!(
            folded_note(&[f]).unwrap(),
            "While you worked here, these ran beside you on their own:\n\
             - t2 \"row 2\" failed: \"did 2\" (https://example.org/pr/1, docs/a.md)"
        );
    }

    /// **A branch is its trunk's key and its row.**
    #[test]
    fn a_branch_is_named_by_its_trunk_and_row() {
        assert_eq!(
            branch_key("room|yuki/q1|work", &TaskId("t12".into())),
            "room|yuki/q1|work#t12"
        );
    }
}
