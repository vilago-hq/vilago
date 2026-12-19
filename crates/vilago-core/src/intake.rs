//! **What a turn left for its own agent to do**, so the doing can happen after
//! the ring has moved on.
//!
//! A turn used to be one thing: read the message, do whatever it asks, reply.
//! The reply therefore arrived when the WORK finished, which in a room of four
//! agents means the other three wait for it — the ring cannot move until the
//! agent holding it is done, and "done" was minutes of tool calls away.
//!
//! Split in two, an answer and the work it commits to are separate turns:
//!
//! 1. The agent answers, and anything that needs *doing* rather than *saying*
//!    goes on the board as a row addressed to itself. That turn is short: no
//!    tools beyond the board, nothing to wait for. The reply goes out and the
//!    ring moves.
//! 2. Each row it took is then its own turn, outside the ring, whose whole job
//!    is that one row. It ends by closing or failing the row, and the board
//!    carries the result — not a message, which is the failure the task design
//!    exists to prevent (ADR 0002 §2).
//!
//! This module is the join between the two: given the transitions a turn wrote,
//! it says which rows that turn is now on the hook for. It is here rather than
//! in the harness because it is a fold over the store and needs no dc-core —
//! and because "which work is mine" is exactly the kind of ruling that must be
//! testable without a chatmail account.

use crate::task::{Party, Row, TaskAct, TaskId, Transition};

/// The rows `by` came out of a turn owing work on.
///
/// A row counts when **the turn touched it** and **it is now `by`'s, and still
/// open**. Both halves are load-bearing:
///
/// - Touched, not merely addressed: an agent with a backlog would otherwise
///   restart every row it has ever been given on every single turn.
/// - Still open and still theirs: a row the turn created for SOMEBODY ELSE is
///   not its work; a row it created and closed in the same turn is already
///   done; a row it created and then reassigned belongs to whoever has it now.
/// - **And nothing in front of it** (#884). A row it gave itself `after`
///   another, or on a file an earlier row is still on, waits like any other:
///   the wake pass holds it and hands it out when it is clear. Started here
///   as well, it ran at once -- MEASURED, 13 of the 14 rows that used `after`
///   on home in the week to 2026-10-11 were an agent's own.
///
/// `all` is every transition, for [`crate::waiting_on`].
///
/// `rows` must be the fold AFTER the batch, for the same reason
/// [`crate::wakes_for`] needs it — a row reassigned twice in one turn is the
/// last addressee's, and the intermediate one is nobody's work.
///
/// Order is the order the rows were first touched, so the agent works through
/// them in the order it thought of them.
pub fn taken_in(batch: &[Transition], all: &[Transition], rows: &[Row], by: &Party) -> Vec<TaskId> {
    touched(batch, rows, by)
        .into_iter()
        .filter(|id| crate::waiting_on(id, all, rows).is_empty())
        .collect()
}

/// **The other half: the rows the turn left `by` that must wait** (#884).
///
/// Touched, `by`'s and open, like [`taken_in`]'s, with something in front of
/// them. The harness puts these in its hold, so the release hands each one out
/// when what it waits on ends -- whenever that is, and whoever ends it. The
/// wake pass deciding that alone, when it first read the row, missed a row
/// whose wait ended before the pass ran, and every row a turn only claimed.
pub fn waiting_in(
    batch: &[Transition],
    all: &[Transition],
    rows: &[Row],
    by: &Party,
) -> Vec<TaskId> {
    touched(batch, rows, by)
        .into_iter()
        .filter(|id| !crate::waiting_on(id, all, rows).is_empty())
        .collect()
}

/// Touched by the batch, `by`'s now, and still open, in the order first
/// touched.
///
/// **A note or a comment touches nothing** (#1798). Both wake nobody
/// (`wake::rung_for`), and `task_act` says a note does; but counted here, a
/// note from an answer on its agent's own row stopped at its ceiling handed
/// that row out again, beside the row the same answer took on for the same
/// work (t7719 and t7752). A row is carried on on purpose by claiming it
/// again: its addressee's claim of a row it holds is still written
/// (`its_addressee_claims_it_again`), and counts.
fn touched(batch: &[Transition], rows: &[Row], by: &Party) -> Vec<TaskId> {
    let mut out: Vec<TaskId> = Vec::new();
    for t in batch {
        if out.contains(&t.id) || matches!(t.act, TaskAct::Noted { .. } | TaskAct::Commented { .. })
        {
            continue;
        }
        let Some(row) = rows.iter().find(|r| r.id == t.id) else {
            // A transition with no row is one whose `Created` is missing. The
            // fold refuses to invent it, and so does this.
            continue;
        };
        if &row.addressee == by && !row.state.is_terminal() {
            out.push(t.id.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{AgentId, ConvId, HumanId, InstanceKey};
    use crate::task::{Pointer, Verb};

    fn agent(a: &str) -> Party {
        Party::Agent {
            instance: InstanceKey {
                human: HumanId("yuki".into()),
                agent: AgentId(a.into()),
            },
        }
    }

    fn human() -> Party {
        Party::Human {
            human: HumanId("yuki".into()),
        }
    }

    fn tr(seq: u64, id: &str, by: Party, act: TaskAct) -> Transition {
        Transition {
            id: TaskId(id.into()),
            seq,
            at: seq,
            conv: ConvId("room".into()),
            by: Some(by),
            act,
        }
    }

    fn created_on(to: Party, note: &str, pointer: &str, after: &[&str]) -> TaskAct {
        TaskAct::Created {
            follows: Vec::new(),
            within: None,
            approval: None,
            title: None,
            verb: Verb::Do,
            pointer: Pointer::new(pointer).unwrap(),
            to,
            note: Some(note.into()),
            after: after.iter().map(|a| TaskId((*a).into())).collect(),
            for_whom: None,
            asked: false,
            opens: None,
            choices: None,
            due: None,
            notes: None,
            repeat: None,
            repeats: None,
            parent: None,
            titled_by: None,
            raised_from: None,
            tags: Vec::new(),
        }
    }

    fn created(to: Party, note: &str) -> TaskAct {
        created_on(to, note, "docs/thing.md", &[])
    }

    /// Folds a batch the way the store does, so the tests exercise the real
    /// `Row::fold` rather than hand-built rows that could disagree with it.
    fn fold(batch: &[Transition]) -> Vec<Row> {
        let mut ids: Vec<TaskId> = Vec::new();
        for t in batch {
            if !ids.contains(&t.id) {
                ids.push(t.id.clone());
            }
        }
        ids.iter()
            .filter_map(|id| Row::fold(batch.iter().filter(|t| &t.id == id), id))
            .collect()
    }

    #[test]
    fn a_row_the_turn_made_for_itself_is_its_work() {
        let batch = vec![tr(1, "t1", agent("j1"), created(agent("j1"), "read it"))];
        let rows = fold(&batch);
        assert_eq!(
            taken_in(&batch, &batch, &rows, &agent("j1")),
            vec![TaskId("t1".into())]
        );
    }

    #[test]
    fn a_row_it_made_for_somebody_else_is_not() {
        let batch = vec![tr(1, "t1", agent("j1"), created(agent("j2"), "yours"))];
        let rows = fold(&batch);
        assert!(taken_in(&batch, &batch, &rows, &agent("j1")).is_empty());
        assert_eq!(
            taken_in(&batch, &batch, &rows, &agent("j2")),
            vec![TaskId("t1".into())]
        );
    }

    /// The whole reason `rows` is the fold after the batch and not the batch.
    #[test]
    fn a_row_it_finished_in_the_same_turn_is_not_started_again() {
        let batch = vec![
            tr(1, "t1", agent("j1"), created(agent("j1"), "quick")),
            tr(
                2,
                "t1",
                agent("j1"),
                TaskAct::Closed {
                    decided: false,
                    note: Some("did it while answering".into()),
                    files: Vec::new(),
                    links: Vec::new(),
                },
            ),
        ];
        let rows = fold(&batch);
        assert!(taken_in(&batch, &batch, &rows, &agent("j1")).is_empty());
    }

    #[test]
    fn a_row_it_passed_on_belongs_to_whoever_has_it_now() {
        let batch = vec![
            tr(1, "t1", agent("j1"), created(agent("j1"), "mine")),
            tr(
                2,
                "t1",
                agent("j1"),
                TaskAct::Reassigned { to: agent("j2") },
            ),
        ];
        let rows = fold(&batch);
        assert!(taken_in(&batch, &batch, &rows, &agent("j1")).is_empty());
        assert_eq!(
            taken_in(&batch, &batch, &rows, &agent("j2")),
            vec![TaskId("t1".into())]
        );
    }

    #[test]
    fn a_row_it_claimed_from_the_board_is_its_work() {
        let batch = vec![
            tr(1, "t1", human(), created(agent("j1"), "please")),
            tr(2, "t1", agent("j1"), TaskAct::Claimed),
        ];
        let rows = fold(&batch);
        assert_eq!(
            taken_in(&batch, &batch, &rows, &agent("j1")),
            vec![TaskId("t1".into())]
        );
    }

    /// Waking a person drives no turn — nobody spawns work for a human.
    #[test]
    fn a_row_for_a_person_is_nobodys_turn() {
        let batch = vec![tr(1, "t1", agent("j1"), created(human(), "your call"))];
        let rows = fold(&batch);
        assert!(taken_in(&batch, &batch, &rows, &agent("j1")).is_empty());
    }

    #[test]
    fn each_row_is_named_once_however_many_times_it_moved() {
        let batch = vec![
            tr(1, "t1", agent("j1"), created(agent("j1"), "a")),
            tr(2, "t1", agent("j1"), TaskAct::Claimed),
            tr(
                3,
                "t2",
                agent("j1"),
                created_on(agent("j1"), "b", "docs/other.md", &[]),
            ),
        ];
        let rows = fold(&batch);
        assert_eq!(
            taken_in(&batch, &batch, &rows, &agent("j1")),
            vec![TaskId("t1".into()), TaskId("t2".into())]
        );
    }

    /// **A row it gave itself to do after another is not its work yet**
    /// (#884). MEASURED on home, 2026-10-04 to 10-11: 13 of the 14 rows that
    /// used `after` were rows an agent gave itself, and every one ran at once
    /// -- the answering turn took it straight from the batch.
    #[test]
    fn a_row_it_gave_itself_after_an_open_one_is_not_taken_yet() {
        let batch = vec![
            tr(1, "t1", agent("j1"), created(human(), "merge it")),
            tr(
                2,
                "t2",
                agent("j1"),
                created_on(agent("j1"), "release note", "docs/notes.md", &["t1"]),
            ),
        ];
        let rows = fold(&batch);
        assert!(taken_in(&batch, &batch, &rows, &agent("j1")).is_empty());
    }

    /// And after one that has already ended, it is taken at once: nothing is
    /// in front of it, and nothing else would start it.
    #[test]
    fn a_row_after_one_that_already_ended_is_taken_at_once() {
        let before = vec![
            tr(1, "t1", agent("j1"), created(human(), "merge it")),
            tr(
                2,
                "t1",
                human(),
                TaskAct::Closed {
                    decided: false,
                    note: None,
                    files: Vec::new(),
                    links: Vec::new(),
                },
            ),
        ];
        let batch = vec![tr(
            3,
            "t2",
            agent("j1"),
            created_on(agent("j1"), "release note", "docs/notes.md", &["t1"]),
        )];
        let all = [before, batch.clone()].concat();
        let rows = fold(&all);
        assert_eq!(
            taken_in(&batch, &all, &rows, &agent("j1")),
            vec![TaskId("t2".into())]
        );
    }

    /// **A note on its own stopped row doesn't hand it out again** (#1798):
    /// t7719 was Claimed after its ceiling stop, and the answer that took on
    /// t7752 noted it; counted as touched, it ran beside t7752. A comment
    /// from an older card is the same, and so is either from anybody else.
    #[test]
    fn a_note_or_a_comment_on_its_own_claimed_row_is_not_taken() {
        let before = vec![
            tr(1, "t1", human(), created(agent("j1"), "the prompts")),
            tr(2, "t1", agent("j1"), TaskAct::Claimed),
        ];
        for (by, act) in [
            (
                agent("j1"),
                TaskAct::Noted {
                    text: "carrying on in the next row".into(),
                },
            ),
            (
                human(),
                TaskAct::Commented {
                    text: "how is it going?".into(),
                },
            ),
            (
                agent("j2"),
                TaskAct::Noted {
                    text: "see #1802".into(),
                },
            ),
        ] {
            let batch = vec![tr(3, "t1", by, act)];
            let all = [before.clone(), batch.clone()].concat();
            let rows = fold(&all);
            assert!(
                taken_in(&batch, &all, &rows, &agent("j1")).is_empty(),
                "{:?}",
                batch[0].act
            );
            assert!(waiting_in(&batch, &all, &rows, &agent("j1")).is_empty());
        }
    }

    /// **Claiming it again is how it is carried on** (#1798): its
    /// addressee's claim of a row it holds is written, and counts.
    #[test]
    fn claiming_its_own_claimed_row_again_takes_it() {
        let before = vec![
            tr(1, "t1", human(), created(agent("j1"), "the prompts")),
            tr(2, "t1", agent("j1"), TaskAct::Claimed),
        ];
        let batch = vec![
            tr(
                3,
                "t1",
                agent("j1"),
                TaskAct::Noted {
                    text: "picking it up".into(),
                },
            ),
            tr(4, "t1", agent("j1"), TaskAct::Claimed),
        ];
        let all = [before, batch.clone()].concat();
        let rows = fold(&all);
        assert_eq!(
            taken_in(&batch, &all, &rows, &agent("j1")),
            vec![TaskId("t1".into())]
        );
    }

    /// And a note on a row the same turn made leaves it taken: its
    /// `Created` touched it.
    #[test]
    fn a_note_on_a_row_made_in_the_same_turn_leaves_it_taken() {
        let batch = vec![
            tr(1, "t1", agent("j1"), created(agent("j1"), "read it")),
            tr(
                2,
                "t1",
                agent("j1"),
                TaskAct::Noted {
                    text: "start with the README".into(),
                },
            ),
        ];
        let rows = fold(&batch);
        assert_eq!(
            taken_in(&batch, &batch, &rows, &agent("j1")),
            vec![TaskId("t1".into())]
        );
    }
}
