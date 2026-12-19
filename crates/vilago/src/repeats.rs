//! **Done on a repeating item makes the next** (#1022 PR 5; LLD §7 and
//! Proposed 7).
//!
//! Made here, once, by the harness: [`crate::work::deliver_wakes`] runs this
//! over the rows it has just swept, after every batch of moves, so every way
//! a row closes -- a tap on the card, an agent's close, an answer -- makes the
//! next one without each of them having to. A row has at most one next: the
//! check runs under the store's lock.

use vilago_core::{DueDate, ForWhom, Party, Row, State, TaskId, Tasks};

/// What `create_checked`'s check says when another pass made the
/// next one first.
const MADE: &str = "the next of this repeat is made already";

/// **Make the next of every repeating item that closed and has none yet**,
/// and say how many were made.
///
/// The next one is the person's own row (Yuki, 2026-10-13, #1022 PR 5's
/// plan): made by them, for them, so it posts no chat line, and Delete tells
/// nobody. It keeps the old one's title, verb, pointer, whom it's for,
/// options, notes and repeat, with the due moved on by the rule; not its
/// ask's note, its Later, or a call when it's done.
pub(crate) fn make_the_next(tasks: &Tasks, rows: &[Row]) -> anyhow::Result<usize> {
    let made_from: std::collections::BTreeSet<&TaskId> =
        rows.iter().filter_map(|r| r.repeats.as_ref()).collect();
    let mut made = 0;
    for row in rows {
        if made_from.contains(&row.id) {
            continue;
        }
        let Some(next) = next_of(row) else {
            continue;
        };
        let Party::Human { human } = &row.addressee else {
            continue;
        };
        let old = row.id.clone();
        // **A gift's next is its person's own** (the final review's I1): made
        // by them, for them -- never the request of whoever gave it, who
        // would see the series, and its repeat, on their own list. Any other
        // keeps whose request it was (deploy's review of #1047).
        let for_whom = if vilago_core::giver(row).is_some() {
            Some(ForWhom::Person {
                human: human.clone(),
                unattended: false,
                call_when_done: false,
            })
        } else {
            row.for_whom.clone().map(|f| match f {
                ForWhom::Person { human, .. } => ForWhom::Person {
                    human,
                    unattended: false,
                    call_when_done: false,
                },
                other => other,
            })
        };
        let result = tasks.create_checked(
            vilago_core::NewRow {
                conv: row.origin.clone(),
                by: Some(Party::Human {
                    human: human.clone(),
                }),
                verb: row.verb,
                pointer: row.pointer.clone(),
                to: row.addressee.clone(),
                title: row.title.clone(),
                for_whom,
                due: Some(next),
                repeat: row.repeat.clone(),
                notes: row.person_notes.clone(),
                repeats: Some(old.clone()),
                choices: row.choices.clone(),
                ..Default::default()
            },
            |all| {
                if all.iter().any(|r| r.repeats.as_ref() == Some(&old)) {
                    anyhow::bail!(MADE)
                }
                Ok(())
            },
        );
        match result {
            Ok(_) => made += 1,
            Err(e) if e.to_string() == MADE => {}
            Err(e) => return Err(e),
        }
    }
    Ok(made)
}

/// The next due of `row`, if it is a person's item that closed with a
/// repeat whose series goes on. Deleted, failed, declined and withdrawn
/// items make none (LLD Proposed 7).
fn next_of(row: &Row) -> Option<DueDate> {
    if row.state != State::Closed || row.dropped || !row.kind.is_a_persons() {
        return None;
    }
    row.repeat.as_ref()?.next_after(row.due.as_ref()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vilago_core::{
        ConvId, DueDate, ForWhom, HumanId, InstanceKey, Party, Pointer, Repeat, Row, Rule, State,
        TaskAct, TaskId, Tasks, Verb, Weekday,
    };

    fn yuki() -> Party {
        Party::Human {
            human: HumanId("yuki".into()),
        }
    }
    fn j1() -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", "j1"),
        }
    }
    fn tuesdays() -> Repeat {
        Repeat {
            rule: Rule::Weekly {
                every: 1,
                days: vec![Weekday::Tue],
            },
            until: None,
        }
    }
    fn due(day: &str) -> DueDate {
        DueDate::new(day, Some("15:00"), "America/Los_Angeles").unwrap()
    }
    /// Yuki's repeating item, raised by j1 in his seat.
    fn item(t: &Tasks, verb: Verb, repeat: Repeat, day: &str) -> Row {
        let made = t
            .create_checked(
                vilago_core::NewRow {
                    conv: ConvId("seat".into()),
                    by: Some(j1()),
                    verb,
                    pointer: Pointer::new("bins").unwrap(),
                    to: yuki(),
                    note: Some("the ask".into()),
                    title: Some("take out the recycling".into()),
                    for_whom: Some(ForWhom::Person {
                        human: HumanId("yuki".into()),
                        unattended: false,
                        call_when_done: true,
                    }),
                    due: Some(due(day)),
                    repeat: Some(repeat),
                    notes: Some("blue bin".into()),
                    choices: (verb == Verb::Decide).then(|| vilago_core::Choices {
                        options: vec!["blue".into(), "green".into()],
                        any: false,
                    }),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        the(t, &made.id)
    }
    fn the(t: &Tasks, id: &TaskId) -> Row {
        t.rows().unwrap().into_iter().find(|r| &r.id == id).unwrap()
    }
    fn act(t: &Tasks, r: &Row, by: Party, action: &str, note: Option<&str>) {
        t.append(
            &r.id,
            &r.origin,
            Some(by),
            vilago_core::act_from(action, note.map(str::to_string), None, Vec::new()).unwrap(),
        )
        .unwrap();
    }
    fn nexts(t: &Tasks, of: &TaskId) -> Vec<Row> {
        t.rows()
            .unwrap()
            .into_iter()
            .filter(|r| r.repeats.as_ref() == Some(of))
            .collect()
    }
    fn run(t: &Tasks) -> usize {
        make_the_next(t, &t.rows().unwrap()).unwrap()
    }

    #[test]
    fn done_makes_the_next_with_its_date_moved_on() {
        let t = Tasks::open(&vilago_core::test_support::scratch("rep-next")).unwrap();
        let r = item(&t, Verb::Do, tuesdays(), "2026-10-13");
        t.append(
            &r.id,
            &r.origin,
            Some(yuki()),
            TaskAct::PutOff {
                step: 1,
                until: Some("2026-10-14".into()),
            },
        )
        .unwrap();
        act(&t, &r, yuki(), "close", None);
        assert_eq!(run(&t), 1);
        let made = nexts(&t, &r.id);
        assert_eq!(made.len(), 1);
        let n = &made[0];
        assert_eq!(n.due, Some(due("2026-10-20")));
        assert_eq!(
            (n.title.as_deref(), n.verb, n.pointer.0.as_str()),
            (Some("take out the recycling"), Verb::Do, "bins")
        );
        assert_eq!(
            (n.repeat.clone(), n.person_notes.as_deref()),
            (Some(tuesdays()), Some("blue bin"))
        );
        assert_eq!(
            (n.poster.clone(), n.addressee.clone()),
            (Some(yuki()), yuki())
        );
        assert_eq!(
            (n.state, n.later.clone()),
            (State::Open, None),
            "Later doesn't carry"
        );
        assert_eq!(n.origin, r.origin);
        assert_eq!(n.ask_note, None, "the ask's note doesn't carry");
        assert!(
            matches!(&n.for_whom, Some(ForWhom::Person { human, call_when_done: false, .. }) if human.0 == "yuki"),
            "{:?}",
            n.for_whom
        );
        assert_eq!(run(&t), 0, "made once");
    }

    /// Review Focus 3.
    #[test]
    fn a_repeat_is_made_once_however_often_it_closes() {
        let t = Tasks::open(&vilago_core::test_support::scratch("rep-once")).unwrap();
        let r = item(&t, Verb::Decide, tuesdays(), "2026-10-13");
        act(&t, &r, yuki(), "decide", Some("blue"));
        assert_eq!(run(&t), 1);
        act(&t, &r, j1(), "reopen", None);
        act(&t, &r, yuki(), "decide", Some("green"));
        assert_eq!(run(&t) + run(&t), 0);
        let made = nexts(&t, &r.id);
        assert_eq!(made.len(), 1);
        assert_eq!(made[0].choices, the(&t, &r.id).choices, "its choices carry");
    }

    #[test]
    fn delete_fail_decline_and_withdraw_make_none() {
        let t = Tasks::open(&vilago_core::test_support::scratch("rep-none")).unwrap();
        for (action, by, note) in [
            ("delete", yuki(), None),
            ("fail", yuki(), Some("no bins")),
            ("decline", yuki(), None),
            ("cancel", j1(), None),
        ] {
            let r = item(&t, Verb::Do, tuesdays(), "2026-10-13");
            act(&t, &r, by, action, note);
        }
        assert_eq!(run(&t), 0);
    }

    #[test]
    fn past_until_the_series_ends() {
        let t = Tasks::open(&vilago_core::test_support::scratch("rep-until")).unwrap();
        let daily = Repeat {
            rule: Rule::Daily { every: 1 },
            until: Some("2026-10-14".into()),
        };
        let r = item(&t, Verb::Do, daily, "2026-10-14");
        act(&t, &r, yuki(), "close", None);
        assert_eq!(run(&t), 0);
    }

    #[test]
    fn the_next_is_quiet() {
        let t = Tasks::open(&vilago_core::test_support::scratch("rep-quiet")).unwrap();
        let r = item(&t, Verb::Do, tuesdays(), "2026-10-13");
        act(&t, &r, yuki(), "close", None);
        let tip = t.tip().unwrap();
        run(&t);
        let mut humans = vilago_core::Humans::default();
        humans.add_human("yuki", "Yuki", "yuki@x");
        let batch: Vec<_> = t
            .sweep(vilago_core::Sweep::Wakes)
            .unwrap()
            .all
            .into_iter()
            .filter(|tr| tr.seq > tip)
            .collect();
        assert_eq!(batch.len(), 1, "the next one's Created");
        assert!(
            vilago_board::moved(&batch, &t.rows().unwrap(), &humans, None).is_empty(),
            "no line in the chat"
        );
        let said = vilago_board::one_move(
            Some("Yuki"),
            None,
            &batch[0].id,
            &batch[0].act,
            None,
            &humans,
        );
        assert_eq!(
            said.as_deref(),
            Some(format!("➕ Yuki added: take out the recycling (#{})", batch[0].id.0).as_str())
        );
    }

    /// **Wired into the wakes**: a close, then `deliver_wakes`, makes it.
    #[tokio::test(flavor = "multi_thread")]
    async fn deliver_wakes_makes_the_next() {
        let i = crate::hermetic::Install::new("rep-wakes", &[("yuki", &["rw1"])]).await;
        let seat = crate::rooms::seat_of(&i.st.registry, &i.agent("rw1").0.key()).unwrap();
        let t = Tasks::open(&i.home).unwrap();
        let made = t
            .create_checked(
                vilago_core::NewRow {
                    conv: seat.clone(),
                    by: Some(Party::Agent {
                        instance: i.agent("rw1").0.key(),
                    }),
                    verb: Verb::Do,
                    pointer: Pointer::new("bins").unwrap(),
                    to: yuki(),
                    title: Some("take out the recycling".into()),
                    due: Some(due("2026-10-13")),
                    repeat: Some(tuesdays()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let r = the(&t, &made.id);
        act(&t, &r, yuki(), "close", None);
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        assert_eq!(nexts(&t, &r.id).len(), 1);
    }

    /// The final review's I1: **the next of a task someone gave is its
    /// person's own**: not the giver's request, and not on the giver's list.
    #[test]
    fn the_next_of_a_gift_is_its_persons_own() {
        let t = Tasks::open(&vilago_core::test_support::scratch("rep-gift")).unwrap();
        let sam = Party::Human {
            human: HumanId("sam".into()),
        };
        let between = ConvId::between(&HumanId("yuki".into()), &HumanId("sam".into()));
        let made = t
            .create_checked(
                vilago_core::NewRow {
                    conv: between.clone(),
                    by: Some(yuki()),
                    verb: Verb::Do,
                    pointer: Pointer::new("plants").unwrap(),
                    to: sam.clone(),
                    title: Some("water the plants".into()),
                    for_whom: Some(ForWhom::Person {
                        human: HumanId("yuki".into()),
                        unattended: false,
                        call_when_done: false,
                    }),
                    due: Some(due("2026-10-13")),
                    repeat: Some(tuesdays()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let r = the(&t, &made.id);
        act(&t, &r, sam, "close", None);
        assert_eq!(run(&t), 1);
        let n = nexts(&t, &r.id).remove(0);
        assert!(
            matches!(&n.for_whom, Some(ForWhom::Person { human, .. }) if human.0 == "sam"),
            "{:?}",
            n.for_whom
        );
        let yuki_h = HumanId("yuki".into());
        let v = vilago_core::Viewer::Person { human: &yuki_h };
        assert!(
            t.view(&v).unwrap().row(&n.id).is_none(),
            "not on Yuki's list"
        );
    }

    /// Deploy's review of #1047 (3): **only a gift's next is its person's
    /// own**; any other keeps whose request it was.
    #[test]
    fn a_repeat_keeps_whose_request_it_is_unless_a_gift() {
        let t = Tasks::open(&vilago_core::test_support::scratch("rep-whose")).unwrap();
        let made = t
            .create_checked(
                vilago_core::NewRow {
                    conv: ConvId("seat".into()),
                    by: Some(j1()),
                    verb: Verb::Do,
                    pointer: Pointer::new("bins").unwrap(),
                    to: yuki(),
                    title: Some("take out the recycling".into()),
                    for_whom: Some(ForWhom::System),
                    due: Some(due("2026-10-13")),
                    repeat: Some(tuesdays()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let r = the(&t, &made.id);
        act(&t, &r, yuki(), "close", None);
        assert_eq!(run(&t), 1);
        let n = nexts(&t, &r.id).remove(0);
        assert_eq!(n.for_whom, Some(ForWhom::System));
    }

    /// **A hand-on keeps the repeat** (#1072, LLD proposed 13), so Yuki's
    /// repeating item, handed to Mia and done by her, comes round again,
    /// as hers.
    #[test]
    fn a_handed_repeat_makes_its_next_for_whoever_has_it() {
        let t = Tasks::open(&vilago_core::test_support::scratch("rep-handed")).unwrap();
        let mia = Party::Human {
            human: HumanId("mia".into()),
        };
        let r = item(&t, Verb::Do, tuesdays(), "2026-10-13");
        t.append(
            &r.id,
            &r.origin,
            Some(yuki()),
            TaskAct::Reassigned { to: mia.clone() },
        )
        .unwrap();
        act(&t, &r, mia.clone(), "close", None);
        assert_eq!(run(&t), 1);
        let n = nexts(&t, &r.id).remove(0);
        assert_eq!(n.addressee, mia);
        assert_eq!(n.repeat, Some(tuesdays()));
        assert!(
            matches!(&n.for_whom, Some(ForWhom::Person { human, .. }) if human.0 == "mia"),
            "{:?}",
            n.for_whom
        );
    }
}
