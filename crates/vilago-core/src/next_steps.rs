//! **When a row ends, who is asked whether a next step is theirs** (#884
//! PR 2). The pure half of `vilago::next_steps`: which ends start a round,
//! whose round each joins, who is asked and in what order, how far a chain
//! has gone with no person, and what `next-steps.json` records.

use crate::ids::InstanceKey;
use crate::task::{ForWhom, Party, Row, TaskAct, TaskId, Transition};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// **How many steps a chain of agents' work may take with no person in it**
/// (Yuki, 2026-10-11). A round whose ends are already this far starts nothing,
/// and the person is told once per row on the room's card. It is the airbag:
/// MEASURED on home, 154 rounds in 8 days, none of them near it.
pub const NEXT_STEPS_BEFORE_A_PERSON: usize = 100;

/// **Whether `t` starts a round** (LLD "When a round runs"): every end -- a
/// close, decided or not, a decline, a failure, a cancel -- on a row that is
/// not an approval (#840), whose person the harness asks itself.
///
/// **Not a stop** (#1296, step 5): its agent stopped it because its person's
/// message replaced it, and what they want now is raised in its place. A
/// round's agents would see the row ended without the correction, and could
/// redo the replaced work. [`NextSteps::mark_begun`] marks it begun, so an
/// older build, which reads a plain cancel, starts none for it either.
pub fn starts_a_round(t: &Transition, rows: &[Row]) -> bool {
    matches!(
        t.act,
        TaskAct::Closed { .. }
            | TaskAct::Declined { .. }
            | TaskAct::Failed { .. }
            | TaskAct::Cancelled { .. }
    ) && !t.act.is_a_stop()
        && rows.iter().any(|r| r.id == t.id && r.approval.is_none())
}

/// **Whether `t` still stands**: nothing since has moved its row's state. A
/// round reads its ends again when it starts and drops one that has.
///
/// **Not a reopen alone** (#1531, B11): a row declined, then handed on or
/// said yes to before its round started, isn't ended any more, and its round
/// had agents raise follow-ups for work that was going ahead. Nor is an end
/// one a later end stands over: that one has a round of its own.
pub fn still_ended(t: &Transition, all: &[Transition]) -> bool {
    !all.iter()
        .any(|x| x.id == t.id && x.seq > t.seq && x.act.state().is_some())
}

/// **Whose round an ended row joins** (LLD "Folding"): the person it is for,
/// else its poster's person. One round carries one person's rows, so its
/// turns share one requester.
pub fn whose_round(row: &Row) -> String {
    match &row.for_whom {
        Some(ForWhom::Person { human, .. }) => format!("person:{}", human.0),
        // **One visitor's rows to a round** (#971 PR 4b): its turns are
        // told whose request it is.
        Some(ForWhom::Stranger { visitor: Some(v) }) => format!("visitor:{}", v.key),
        Some(ForWhom::Stranger { visitor: None }) => "stranger".into(),
        Some(ForWhom::System) => "system".into(),
        None => match &row.poster {
            Some(Party::Human { human }) => format!("person:{}", human.0),
            Some(Party::Agent { instance }) => format!("person:{}", instance.human.0),
            None => "system".into(),
        },
    }
}

/// **The rows raised while `id` was worked**, oldest first: every `Created`
/// whose `within` names it.
pub fn raised_within(all: &[Transition], id: &TaskId) -> Vec<TaskId> {
    all.iter()
        .filter(|t| matches!(&t.act, TaskAct::Created { within: Some(w), .. } if w == id))
        .map(|t| t.id.clone())
        .collect()
}

/// **Who a round asks, in order** (LLD "Who is asked"):
/// 1. each end's asker, when an agent asked, even one not seated here;
/// 2. then the seated agents, in the order given.
///
/// Left out of an end: whoever made it, and an agent with an open row of its
/// own whose `after` already names it. An agent is left out of the round only
/// when it is left out of every end.
pub fn who_is_asked(
    ends: &[&Transition],
    seated: &[InstanceKey],
    all: &[Transition],
    rows: &[Row],
) -> Vec<InstanceKey> {
    let left_out = |k: &InstanceKey, t: &Transition| -> bool {
        let me = Party::Agent {
            instance: k.clone(),
        };
        t.by.as_ref() == Some(&me) || waits_on(&me, &t.id, all, rows)
    };
    let mut out: Vec<InstanceKey> = Vec::new();
    for t in ends {
        let asker = rows
            .iter()
            .find(|r| r.id == t.id)
            .and_then(|r| r.poster.as_ref());
        if let Some(Party::Agent { instance }) = asker {
            if !left_out(instance, t) && !out.contains(instance) {
                out.push(instance.clone());
            }
        }
    }
    for k in seated {
        if !out.contains(k) && ends.iter().any(|t| !left_out(k, t)) {
            out.push(k.clone());
        }
    }
    out
}

/// Whether `who` has an open row of its own whose `after` names `id`.
fn waits_on(who: &Party, id: &TaskId, all: &[Transition], rows: &[Row]) -> bool {
    all.iter().any(|c| match &c.act {
        TaskAct::Created { after, .. } if after.contains(id) => rows
            .iter()
            .any(|r| r.id == c.id && r.addressee == *who && !r.state.is_terminal()),
        _ => false,
    })
}

/// **How many next steps a row is from the last thing a person did**
/// (LLD "The chain ceiling"). Folded from the store, with nothing kept beside
/// it, as `handoffs_since_a_person` is:
/// - **0** when a person posted the row or made any transition on it;
/// - otherwise the largest of each row in `follows` plus one, and the row in
///   `within`;
/// - **0** for a row with neither: an answering turn or a job raised it, and
///   a person started both;
/// - **plus one for each end of the row after its first since a person last
///   moved it** (the final review): an agent reopening a row and another
///   ending it again is a round each time, and the count has to move or that
///   loop has no bound.
pub fn steps_since_a_person(all: &[Transition], id: &TaskId) -> usize {
    let touched: BTreeSet<&TaskId> = all
        .iter()
        .filter(|t| matches!(t.by, Some(Party::Human { .. })))
        .map(|t| &t.id)
        .collect();
    // Each row's ends since a person last moved it, which is since it was
    // made when no person ever has.
    let mut ends: BTreeMap<&TaskId, usize> = BTreeMap::new();
    for t in all {
        if matches!(t.by, Some(Party::Human { .. })) {
            ends.insert(&t.id, 0);
        }
        if matches!(
            t.act,
            TaskAct::Closed { .. }
                | TaskAct::Declined { .. }
                | TaskAct::Failed { .. }
                | TaskAct::Cancelled { .. }
        ) {
            *ends.entry(&t.id).or_default() += 1;
        }
    }
    // In the store's order: a row names only rows asked for before it.
    let mut steps: BTreeMap<&TaskId, usize> = BTreeMap::new();
    for t in all {
        let TaskAct::Created {
            follows, within, ..
        } = &t.act
        else {
            continue;
        };
        let n = if touched.contains(&t.id) {
            0
        } else {
            let after_a_round = follows
                .iter()
                .map(|f| steps.get(f).copied().unwrap_or(0) + 1)
                .max()
                .unwrap_or(0);
            let inside = within
                .as_ref()
                .and_then(|w| steps.get(w).copied())
                .unwrap_or(0);
            after_a_round.max(inside)
        };
        let again = ends.get(&t.id).copied().unwrap_or(0).saturating_sub(1);
        steps.insert(&t.id, n + again);
    }
    steps.get(id).copied().unwrap_or(0)
}

/// **`next-steps.json`** (LLD "Restart"): where history stops, which ends'
/// rounds have begun, and which rows the ceiling's line was said for.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NextSteps {
    /// No end at or below this gets a round. `None` until the first round or
    /// boot; boot sets it to the store's tip, so history is never replayed.
    #[serde(default)]
    pub floor: Option<u64>,
    /// Ends above the floor whose round has begun.
    #[serde(default)]
    pub begun: BTreeSet<u64>,
    /// Rows the ceiling's line has been said for, once each.
    #[serde(default)]
    pub said_at_ceiling: BTreeSet<TaskId>,
    /// **Ends a wake pass of this harness queued** whose round has not begun
    /// (the final review): what boot owes. An end a pass went past without
    /// queueing was an older harness's, and is not replayed.
    #[serde(default)]
    pub queued: BTreeSet<u64>,
}

impl NextSteps {
    /// **Marks `seqs` begun and returns the ones that were not already**,
    /// oldest first: a round runs only those, so an end runs at most once.
    /// Then moves the floor up past every end that has begun, and prunes.
    pub fn claim(&mut self, seqs: &[u64], all: &[Transition], rows: &[Row]) -> Vec<u64> {
        // Only a test reaches a round before boot has set the floor; it
        // starts just below the first end it claims.
        let floor = *self
            .floor
            .get_or_insert_with(|| seqs.iter().min().map_or(0, |s| s.saturating_sub(1)));
        for s in seqs {
            self.queued.remove(s);
        }
        let mut mine: Vec<u64> = seqs
            .iter()
            .copied()
            .filter(|s| *s > floor && self.begun.insert(*s))
            .collect();
        mine.sort_unstable();
        mine.dedup();
        self.advance(all, rows);
        mine
    }

    /// **Ends that start no round, marked begun** (#1296, step 5): a stop.
    /// An older build reads it as a cancel, and its pass, or its boot, finds
    /// it begun and starts nothing. The floor isn't moved here: a stop starts
    /// no round, so [`NextSteps::claim`] moves it past.
    pub fn mark_begun(&mut self, seqs: &[u64]) {
        let floor = self.floor.unwrap_or(0);
        self.begun
            .extend(seqs.iter().copied().filter(|s| *s > floor));
    }

    /// **The first boot with rounds starts at the store's tip.** A floor once
    /// set is never moved here.
    pub fn start_at(&mut self, tip: u64) {
        if self.floor.is_none() {
            self.floor = Some(tip);
        }
    }

    /// **A wake pass queued these ends' rounds**, recorded before its cursor
    /// moves past them, so boot can tell them from ends a pass of an older
    /// harness went past.
    pub fn note_queued(&mut self, seqs: &[u64]) {
        let floor = self.floor.unwrap_or(0);
        self.queued.extend(
            seqs.iter()
                .copied()
                .filter(|s| *s > floor && !self.begun.contains(s)),
        );
    }

    /// **What boot owes** (LLD "Restart"; the final review): the ends a pass
    /// of this harness queued whose round never began, oldest first. The
    /// first boot starts the floor at `tip`. An end at or below `passed`, the
    /// wake cursor, that was never queued was an older harness's -- rolled
    /// back and forward again -- and is marked begun, so it is not replayed
    /// and the floor moves past it. An end above `passed` is left to the
    /// first wake pass.
    pub fn at_boot(&mut self, tip: u64, passed: u64, all: &[Transition], rows: &[Row]) -> Vec<u64> {
        self.start_at(tip);
        let floor = self.floor.unwrap_or(tip);
        let owed: Vec<u64> = self
            .queued
            .iter()
            .copied()
            .filter(|s| *s > floor && !self.begun.contains(s))
            .collect();
        for t in all
            .iter()
            .filter(|t| t.seq > floor && t.seq <= passed && starts_a_round(t, rows))
        {
            if !self.queued.contains(&t.seq) {
                self.begun.insert(t.seq);
            }
        }
        self.advance(all, rows);
        owed
    }

    fn advance(&mut self, all: &[Transition], rows: &[Row]) {
        let Some(start) = self.floor else {
            return;
        };
        let mut floor = start;
        for t in all
            .iter()
            .filter(|t| t.seq > start && starts_a_round(t, rows))
        {
            if !self.begun.contains(&t.seq) {
                break;
            }
            floor = t.seq;
        }
        self.begun.retain(|s| *s > floor);
        self.queued.retain(|s| *s > floor);
        self.floor = Some(floor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::ConvId;
    use crate::task::{fold_rows, NewRow, Pointer, Verb};
    use crate::HumanId;

    fn id(s: &str) -> TaskId {
        TaskId(s.into())
    }
    fn agent(name: &str) -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", name),
        }
    }
    fn yuki() -> Party {
        Party::Human {
            human: HumanId("yuki".into()),
        }
    }
    fn keys(names: &[&str]) -> Vec<InstanceKey> {
        names.iter().map(|n| InstanceKey::new("yuki", n)).collect()
    }
    fn follows(ids: &[&str]) -> NewRow {
        NewRow {
            follows: ids.iter().map(|i| id(i)).collect(),
            ..Default::default()
        }
    }
    fn within(i: &str) -> NewRow {
        NewRow {
            within: Some(id(i)),
            ..Default::default()
        }
    }
    /// Row `t<seq>`, asked by `by` of `to`, waiting on `after`, and raised
    /// where `raised` says.
    fn created(seq: u64, by: Party, to: Party, after: &[&str], raised: NewRow) -> Transition {
        NewRow {
            conv: ConvId("crew".into()),
            by: Some(by),
            verb: Verb::Do,
            pointer: Pointer(format!("f{seq}")),
            to,
            after: after.iter().map(|a| id(a)).collect(),
            follows: raised.follows,
            within: raised.within,
            ..Default::default()
        }
        .made(seq, seq)
    }
    fn act(seq: u64, on: &str, by: Party, act: TaskAct) -> Transition {
        Transition {
            id: id(on),
            seq,
            at: seq,
            conv: ConvId("crew".into()),
            by: Some(by),
            act,
        }
    }
    fn closed() -> TaskAct {
        TaskAct::Closed {
            note: None,
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        }
    }

    #[test]
    fn every_end_starts_a_round_and_nothing_else_does() {
        let ends = [
            closed(),
            TaskAct::Closed {
                note: None,
                files: Vec::new(),
                decided: true,
                links: Vec::new(),
            },
            TaskAct::Declined {
                note: None,
                files: Vec::new(),
                dropped: false,
            },
            TaskAct::Failed {
                note: None,
                files: Vec::new(),
            },
            TaskAct::cancelled(None),
        ];
        let others = [
            TaskAct::Claimed,
            TaskAct::Reopened { note: None },
            TaskAct::Reassigned { to: agent("j3") },
            TaskAct::Allowed { note: None },
        ];
        let made = created(1, yuki(), agent("j1"), &[], NewRow::default());
        for a in ends {
            let all = vec![made.clone(), act(2, "t1", agent("j1"), a.clone())];
            assert!(starts_a_round(&all[1], &fold_rows(&all)), "{a:?}");
        }
        for a in others {
            let all = vec![made.clone(), act(2, "t1", agent("j1"), a.clone())];
            assert!(!starts_a_round(&all[1], &fold_rows(&all)), "{a:?}");
        }
        assert!(
            !starts_a_round(&made, &fold_rows(std::slice::from_ref(&made))),
            "a creation ends nothing"
        );
    }

    /// **A stop starts no round** (#1296, step 5), and marked begun, an older
    /// build's pass, which reads a plain cancel and claims it, gets nothing to
    /// run. The floor still moves past it with the next end.
    #[test]
    fn a_stop_starts_no_round_even_on_an_older_build() {
        let made = created(1, yuki(), agent("j1"), &[], NewRow::default());
        let stop = act(
            2,
            "t1",
            agent("j1"),
            TaskAct::Cancelled {
                note: Some("j1 stopped it for Yuki".into()),
                stopped_for: Some(HumanId("yuki".into())),
                replaced_by: None,
            },
        );
        let all = vec![made.clone(), stop.clone()];
        let rows = fold_rows(&all);
        assert!(!starts_a_round(&stop, &rows), "a stop started a round");
        let mut n = NextSteps::default();
        n.start_at(1);
        n.mark_begun(&[stop.seq]);
        assert!(
            n.claim(&[stop.seq], &all, &rows).is_empty(),
            "an older build's pass would start a round for it"
        );
        let later = created(3, yuki(), agent("j1"), &[], NewRow::default());
        let done = act(4, "t3", agent("j1"), closed());
        let all = vec![made, stop, later, done.clone()];
        let rows = fold_rows(&all);
        assert_eq!(n.claim(&[done.seq], &all, &rows), vec![done.seq]);
        assert_eq!(n.floor, Some(done.seq), "the floor moved past the stop");
    }

    /// **An approval row starts none** (#840): its person is asked by the harness.
    #[test]
    fn an_approval_row_starts_no_round() {
        let mut made = created(1, agent("j1"), yuki(), &[], NewRow::default());
        if let TaskAct::Created { approval, .. } = &mut made.act {
            *approval = Some("installs:1".into());
        }
        let all = vec![made, act(2, "t1", yuki(), closed())];
        assert!(!starts_a_round(&all[1], &fold_rows(&all)));
    }

    #[test]
    fn an_end_reopened_since_has_not_ended() {
        let all = vec![
            created(1, yuki(), agent("j1"), &[], NewRow::default()),
            act(2, "t1", agent("j1"), closed()),
            act(3, "t1", yuki(), TaskAct::Reopened { note: None }),
            act(4, "t1", agent("j1"), closed()),
        ];
        assert!(!still_ended(&all[1], &all));
        assert!(still_ended(&all[3], &all));
    }

    /// **Nor an end handed on, or said yes to, before its round** (#1531,
    /// B11): j1 declined it, and Yuki gave it to j2 -- or, an ask, Mia said
    /// yes -- before its round started. It isn't ended, and its round is
    /// dropped. A later end stands over an earlier one; a note moves nothing.
    #[test]
    fn an_end_handed_on_before_its_round_is_dropped() {
        for after in [
            TaskAct::Reassigned { to: agent("j2") },
            TaskAct::Allowed { note: None },
            TaskAct::Claimed,
            TaskAct::cancelled(None),
        ] {
            let all = vec![
                created(1, yuki(), agent("j1"), &[], NewRow::default()),
                act(
                    2,
                    "t1",
                    agent("j1"),
                    TaskAct::Declined {
                        note: Some("not mine".into()),
                        files: Vec::new(),
                        dropped: false,
                    },
                ),
                act(3, "t1", yuki(), after.clone()),
            ];
            assert!(!still_ended(&all[1], &all), "{after:?}");
        }
        let noted = vec![
            created(1, yuki(), agent("j1"), &[], NewRow::default()),
            act(2, "t1", agent("j1"), closed()),
            act(
                3,
                "t1",
                yuki(),
                TaskAct::Noted {
                    text: "thanks".into(),
                },
            ),
        ];
        assert!(still_ended(&noted[1], &noted), "a note");
    }

    /// **Whose round:** the person it is for, else the poster's person.
    #[test]
    fn a_rows_round_is_its_persons() {
        let mut made = created(1, agent("j1"), agent("j2"), &[], NewRow::default());
        let all = vec![made.clone()];
        assert_eq!(whose_round(&fold_rows(&all)[0]), "person:yuki");
        for (w, want) in [
            (
                crate::ForWhom::Person {
                    human: HumanId("mia".into()),
                    unattended: false,
                    call_when_done: false,
                },
                "person:mia",
            ),
            (crate::ForWhom::Stranger { visitor: None }, "stranger"),
            (
                crate::ForWhom::Stranger {
                    visitor: Some(crate::AskedBy {
                        key: "AAAA1111".into(),
                        name: "Ann".into(),
                    }),
                },
                "visitor:AAAA1111",
            ),
            (crate::ForWhom::System, "system"),
        ] {
            if let TaskAct::Created { for_whom, .. } = &mut made.act {
                *for_whom = Some(w);
            }
            assert_eq!(
                whose_round(&fold_rows(std::slice::from_ref(&made))[0]),
                want
            );
        }
    }

    #[test]
    fn the_rows_raised_while_a_row_was_worked() {
        let all = vec![
            created(1, yuki(), agent("j1"), &[], NewRow::default()),
            created(2, agent("j1"), agent("j2"), &[], within("t1")),
            created(3, agent("j1"), agent("j3"), &[], within("t1")),
            created(4, agent("j2"), agent("j3"), &[], within("t9")),
        ];
        assert_eq!(raised_within(&all, &id("t1")), vec![id("t2"), id("t3")]);
    }

    /// **The #855 shape** (LLD test 4): j2 closes a row j3 asked for.
    #[test]
    fn the_asker_first_then_the_room_and_never_the_closer() {
        let all = vec![
            created(1, agent("j3"), agent("j2"), &[], NewRow::default()),
            act(2, "t1", agent("j2"), closed()),
        ];
        let rows = fold_rows(&all);
        assert_eq!(
            who_is_asked(&[&all[1]], &keys(&["j1", "j2", "j3"]), &all, &rows),
            keys(&["j3", "j1"])
        );
    }

    /// **Its next step is already on the board** (LLD test 7).
    #[test]
    fn an_agent_whose_row_already_waits_on_it_is_not_asked() {
        let all = vec![
            created(1, agent("j3"), agent("j2"), &[], NewRow::default()),
            created(2, agent("j1"), agent("j1"), &["t1"], NewRow::default()),
            act(3, "t1", agent("j2"), closed()),
        ];
        let rows = fold_rows(&all);
        assert_eq!(
            who_is_asked(&[&all[2]], &keys(&["j1", "j2", "j3"]), &all, &rows),
            keys(&["j3"])
        );
    }

    /// **The #t357 shape** (LLD "Who is asked"): a row the closer gave j1 while
    /// working this one does not leave j1 out. Its check shows that row.
    #[test]
    fn an_agent_given_a_row_by_the_closer_is_still_asked() {
        let all = vec![
            created(1, agent("j3"), agent("j2"), &[], NewRow::default()),
            created(2, agent("j2"), agent("j1"), &[], within("t1")),
            act(3, "t1", agent("j2"), closed()),
        ];
        let rows = fold_rows(&all);
        assert_eq!(
            who_is_asked(&[&all[2]], &keys(&["j1", "j2", "j3"]), &all, &rows),
            keys(&["j3", "j1"])
        );
    }

    /// A person who asked is told by the card, and not asked; an agent that
    /// asked is asked although it is not seated here.
    #[test]
    fn a_person_who_asked_is_not_asked_and_an_agent_from_outside_is() {
        let by_yuki = vec![
            created(1, yuki(), agent("j2"), &[], NewRow::default()),
            act(2, "t1", agent("j2"), closed()),
        ];
        assert_eq!(
            who_is_asked(
                &[&by_yuki[1]],
                &keys(&["j1", "j2"]),
                &by_yuki,
                &fold_rows(&by_yuki)
            ),
            keys(&["j1"])
        );
        let by_j9 = vec![
            created(1, agent("j9"), agent("j2"), &[], NewRow::default()),
            act(2, "t1", agent("j2"), closed()),
        ];
        assert_eq!(
            who_is_asked(
                &[&by_j9[1]],
                &keys(&["j1", "j2"]),
                &by_j9,
                &fold_rows(&by_j9)
            ),
            keys(&["j9", "j1"])
        );
    }

    /// **Nobody left to ask** (LLD test 9): a one-to-one whose only agent ended it.
    #[test]
    fn a_one_to_one_whose_only_agent_ended_it_asks_nobody() {
        let all = vec![
            created(1, yuki(), agent("o1"), &[], NewRow::default()),
            act(2, "t1", agent("o1"), closed()),
        ];
        assert!(who_is_asked(&[&all[1]], &keys(&["o1"]), &all, &fold_rows(&all)).is_empty());
    }

    /// **Review focus 4:** a room nobody could read still asks the asker.
    #[test]
    fn with_nobody_seated_only_the_asker_is_asked() {
        let all = vec![
            created(1, agent("j3"), agent("j2"), &[], NewRow::default()),
            act(2, "t1", agent("j2"), closed()),
        ];
        assert_eq!(
            who_is_asked(&[&all[1]], &[], &all, &fold_rows(&all)),
            keys(&["j3"])
        );
    }

    /// With several ends, an agent is left out only when it is left out for each.
    #[test]
    fn with_several_ends_an_agent_is_left_out_only_for_all_of_them() {
        let mut all = vec![
            created(1, yuki(), agent("j1"), &[], NewRow::default()),
            act(2, "t1", agent("j1"), closed()),
            created(3, yuki(), agent("j2"), &[], NewRow::default()),
            act(4, "t3", agent("j2"), closed()),
        ];
        let rows = fold_rows(&all);
        assert_eq!(
            who_is_asked(&[&all[1], &all[3]], &keys(&["j1", "j2"]), &all, &rows),
            keys(&["j1", "j2"])
        );
        all[3].by = Some(agent("j1"));
        let rows = fold_rows(&all);
        assert_eq!(
            who_is_asked(&[&all[1], &all[3]], &keys(&["j1", "j2"]), &all, &rows),
            keys(&["j2"])
        );
    }

    /// t1 Yuki's; j2's next steps raise t3 and t5, each following the end
    /// before it; j1 raises t6 while working t5.
    fn a_chain() -> Vec<Transition> {
        vec![
            created(1, yuki(), agent("j1"), &[], NewRow::default()),
            act(2, "t1", agent("j1"), closed()),
            created(3, agent("j2"), agent("j1"), &[], follows(&["t1"])),
            act(4, "t3", agent("j1"), closed()),
            created(5, agent("j2"), agent("j1"), &[], follows(&["t3"])),
            created(6, agent("j1"), agent("j3"), &[], within("t5")),
        ]
    }

    #[test]
    fn a_chain_with_no_person_counts_its_steps() {
        let all = a_chain();
        assert_eq!(
            steps_since_a_person(&all, &id("t1")),
            0,
            "a person asked for it"
        );
        assert_eq!(steps_since_a_person(&all, &id("t3")), 1);
        assert_eq!(steps_since_a_person(&all, &id("t5")), 2);
        assert_eq!(
            steps_since_a_person(&all, &id("t6")),
            2,
            "raised inside t5's work"
        );
    }

    /// **A person moving any row in the chain starts it again** (LLD test 11).
    #[test]
    fn a_person_moving_a_row_in_the_chain_starts_it_again() {
        let mut all = a_chain();
        all.push(act(7, "t3", yuki(), TaskAct::Reopened { note: None }));
        assert_eq!(steps_since_a_person(&all, &id("t3")), 0);
        assert_eq!(steps_since_a_person(&all, &id("t5")), 1);
        assert_eq!(steps_since_a_person(&all, &id("t6")), 1);
    }

    /// **Each end of a row is a step** (#884 PR 2, the final review): an
    /// agent reopening a row it asked for, and another ending it again, is a
    /// round each time, and the count must move or the loop has no bound.
    #[test]
    fn a_row_ended_again_with_no_person_counts_each_end() {
        let mut all = vec![
            created(1, agent("j3"), agent("j2"), &[], NewRow::default()),
            act(2, "t1", agent("j2"), closed()),
        ];
        assert_eq!(steps_since_a_person(&all, &id("t1")), 0);
        all.push(act(3, "t1", agent("j3"), TaskAct::Reopened { note: None }));
        all.push(act(4, "t1", agent("j2"), closed()));
        assert_eq!(
            steps_since_a_person(&all, &id("t1")),
            1,
            "its second end is a step"
        );
        all.push(act(5, "t1", agent("j3"), TaskAct::Reopened { note: None }));
        all.push(act(6, "t1", agent("j2"), closed()));
        assert_eq!(steps_since_a_person(&all, &id("t1")), 2);
        all.push(created(7, agent("j3"), agent("j1"), &[], follows(&["t1"])));
        assert_eq!(
            steps_since_a_person(&all, &id("t7")),
            3,
            "and a row after it counts on"
        );
        all.push(act(8, "t1", yuki(), TaskAct::Reopened { note: None }));
        all.push(act(9, "t1", agent("j2"), closed()));
        assert_eq!(
            steps_since_a_person(&all, &id("t1")),
            0,
            "one end since Yuki moved it"
        );
    }

    /// A row with neither field was raised by an answering turn or a job,
    /// and a person started both.
    #[test]
    fn a_row_raised_with_neither_starts_at_nought() {
        let all = vec![created(1, agent("j1"), agent("j2"), &[], NewRow::default())];
        assert_eq!(steps_since_a_person(&all, &id("t1")), 0);
    }

    #[test]
    fn the_ceiling_is_a_hundred_steps() {
        let mut all = vec![created(1, yuki(), agent("j1"), &[], NewRow::default())];
        for seq in 2..=101 {
            all.push(created(
                seq,
                agent("j2"),
                agent("j1"),
                &[],
                follows(&[&format!("t{}", seq - 1)]),
            ));
        }
        assert_eq!(NEXT_STEPS_BEFORE_A_PERSON, 100);
        assert_eq!(steps_since_a_person(&all, &id("t100")), 99);
        assert_eq!(steps_since_a_person(&all, &id("t101")), 100);
    }

    fn two_ends() -> Vec<Transition> {
        vec![
            created(1, yuki(), agent("j1"), &[], NewRow::default()),
            act(2, "t1", agent("j1"), closed()),
            created(3, yuki(), agent("j2"), &[], NewRow::default()),
            act(4, "t3", agent("j2"), closed()),
            created(5, yuki(), agent("j3"), &[], NewRow::default()),
            act(6, "t5", agent("j3"), TaskAct::Claimed),
            act(
                7,
                "t5",
                agent("j3"),
                TaskAct::Failed {
                    note: None,
                    files: Vec::new(),
                },
            ),
        ]
    }

    /// **Each end's round begins once**, and the floor moves past what has.
    #[test]
    fn a_round_claims_its_ends_once() {
        let all = two_ends();
        let rows = fold_rows(&all);
        let mut n = NextSteps::default();
        n.note_queued(&[2, 4]);
        assert_eq!(n.claim(&[2], &all, &rows), vec![2]);
        assert_eq!(n.claim(&[2, 4], &all, &rows), vec![4]);
        assert!(n.claim(&[2, 4], &all, &rows).is_empty());
        assert_eq!(n.floor, Some(4), "the floor moved up past both");
        assert!(n.begun.is_empty(), "and what it passed is pruned");
        assert!(n.queued.is_empty(), "a claimed end is no longer owed");
    }

    /// **Boot runs the ends this harness queued and never began** (LLD test
    /// 12; the final review). An end a wake pass passed without queueing was
    /// an older harness's, before a roll forward, and is not replayed. An end
    /// no pass has reached yet is left to the first one.
    #[test]
    fn boot_runs_what_was_queued_and_never_began() {
        let all = two_ends();
        let rows = fold_rows(&all);
        let mut n = NextSteps::default();
        n.start_at(1);
        // A pass queued 2 and the process stopped; an older harness's pass
        // passed 4; no pass has reached 7.
        n.note_queued(&[2]);
        assert_eq!(n.at_boot(1, 4, &all, &rows), vec![2]);
        assert_eq!(n.claim(&[2], &all, &rows), vec![2]);
        assert_eq!(n.floor, Some(4), "4 was an older harness's, and is passed");
        assert!(
            n.at_boot(7, 4, &all, &rows).is_empty(),
            "7 is left to the wake pass"
        );
        assert_eq!(n.floor, Some(4));
        n.start_at(9);
        assert_eq!(n.floor, Some(4), "a floor once set is not moved by boot");
    }
}
