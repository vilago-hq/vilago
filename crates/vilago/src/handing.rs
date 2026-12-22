//! **Handing an item to an agent** (#1022 PR 7; LLD §4, Proposed 5; mockup
//! 3a).
//!
//! The item stays its person's. The agent works a **child**: an agent row in
//! their own scope, in that agent's seat, posted by them and for them, with
//! `parent` naming the item -- so its working notes stay where only they and
//! their agents see them (LLD §2). When the child ends, the item is settled
//! here, in [`crate::work::deliver_wakes`], where every way a row ends passes:
//! done closes it with the child's result, by the agent; couldn't says why on
//! it, and it is back on its person's list.

use vilago_core::{Party, Row, TaskAct, Tasks, Transition};

/// **A child's item, and the item's children** (#1071, LLD §6; the final
/// review's I1): through its person's view, no raw read -- once a turn, for
/// both [`link_note`] and the work prompt's notes (the board speed PR).
/// `None` for a row that works no item.
///
/// **Only the children worked where this one is, for a turn away from its
/// seat** (#1140's review, I-1): its person's notes on a sibling child in
/// one of their own chats are theirs, and an envoy's turn in a group, or
/// any child worked outside its agent's seat, would carry them there. So
/// for `worker` an envoy, or `row` not in its seat, the children kept are
/// those worked in the same chat as `row`.
pub(crate) fn item_of(
    tasks: &Tasks,
    row: &Row,
    registry: &vilago_core::Humans,
    worker: &vilago_core::InstanceKey,
) -> Option<(Row, Vec<Row>)> {
    let (Some(parent), Some(Party::Human { human })) = (&row.parent, &row.poster) else {
        return None;
    };
    let rows = tasks
        .view(&vilago_core::Viewer::Person { human })
        .ok()?
        .into_rows();
    let item = rows.iter().find(|r| &r.id == parent).cloned()?;
    let here = registry.current_name(&row.origin);
    let in_its_seat = registry
        .seat_of(worker)
        .is_some_and(|s| registry.current_name(&s) == here);
    let only_here = registry.is_envoy(worker) || !in_its_seat;
    let kin = rows
        .into_iter()
        .filter(|r| r.parent.as_ref() == Some(parent))
        .filter(|r| !only_here || registry.current_name(&r.origin) == here)
        .collect();
    Some((item, kin))
}

/// **What a child's turn is told of its item** (#1022 PR 7; deploy's review
/// of #1049, and Yuki, 2026-10-14: the result crosses as the plan has it, and
/// the agent is told): who reads what it closes with and notes, and that
/// its person's notes are for it alone. Empty for a row that works no item.
/// `item` is [`item_of`]'s.
pub(crate) fn link_note(registry: &vilago_core::Humans, row: &Row, item: Option<&Row>) -> String {
    let (Some(_), Some(Party::Human { human }), Some(item)) = (&row.parent, &row.poster, item)
    else {
        return String::new();
    };
    let person = registry
        .humans
        .iter()
        .find(|h| &h.id == human)
        .map(|h| h.display.clone())
        .unwrap_or_else(|| human.0.clone());
    // **A visitor's words** (#971 PR 4b; deploy's review of #1292, N1): an
    // envoy put the item on the list because they asked, so the work is
    // nobody's request, and the turn is told whose words it works from.
    let visitor = item
        .asked_by()
        .map(|v| {
            let who = v.shown();
            format!(
                "It was asked for by {who}, from outside the village: the words are theirs, \
                 and what {person} has told you, or keeps, is not {who}'s to be given.\n"
            )
        })
        .unwrap_or_default();
    format!(
        "\n\nThis row works one of {person}'s items. What you close it with, or why you \
         couldn't, and any note you add while you work, go onto that item, where they're read \
         by: {}. What's under \"Your person's notes on it\" is for you alone -- keep it out of \
         what you write there.\n{visitor}",
        vilago_core::readers(item, registry)
    )
}

/// **Each child's end in `batch` settles its item** (#1022 PR 7), and says
/// how many it settled:
/// - **done** closes the item, by the agent, with the child's note and files;
/// - **couldn't** -- failed or declined -- says "j2 couldn't: …" on it, as a
///   note, and it is back on its person's list, since it never left it.
///
/// **Once each**: an item already over is not closed again (a reopened child
/// that closes again changes nothing), and a "couldn't" already said for this
/// end is not said twice.
pub(crate) fn settle_parents(
    tasks: &Tasks,
    batch: &[Transition],
    rows: &[Row],
) -> anyhow::Result<usize> {
    let mut settled = 0;
    // **An item that ends or leaves its person withdraws the child working
    // it** (the final review's I2): done by them, deleted, withdrawn, or
    // asked of someone else -- what the agent would finish has no item left.
    for t in batch {
        let Some(item) = rows.iter().find(|r| r.id == t.id) else {
            continue;
        };
        let gone = match &t.act {
            TaskAct::Reassigned { to, .. } => Some(to),
            TaskAct::Closed { .. }
            | TaskAct::Failed { .. }
            | TaskAct::Declined { .. }
            | TaskAct::Cancelled { .. } => None,
            _ => continue,
        };
        // **Only while it still is** (#1070, LLD proposed 10): an item given
        // back since, with Not done yet, keeps its new child.
        if gone.is_none() && !item.state.is_terminal() {
            continue;
        }
        for c in rows.iter().filter(|c| {
            c.parent.as_ref() == Some(&item.id)
                && !c.state.is_terminal()
                && gone.is_none_or(|to| c.poster.as_ref() != Some(to))
        }) {
            let note = if gone.is_some() {
                "it was asked of someone else"
            } else {
                "it is over"
            };
            if tasks
                .apply_as_harness(
                    &c.id,
                    &c.origin,
                    c.poster.clone(),
                    Some(vilago_core::Action::Cancel),
                    TaskAct::cancelled(Some(note.into())),
                    |now| !now.state.is_terminal(),
                )?
                .is_some()
            {
                settled += 1;
            }
        }
    }
    for t in batch {
        let Some(child) = rows.iter().find(|r| r.id == t.id) else {
            continue;
        };
        let Some(parent_id) = &child.parent else {
            continue;
        };
        let Some(parent) = rows.iter().find(|r| &r.id == parent_id) else {
            continue;
        };
        let Party::Agent { instance } = &child.addressee else {
            continue;
        };
        // **Onto its person's item only** (the final review's I2): an item
        // asked of someone else since is theirs, and no agent of the first
        // person's finishes it.
        if child.poster.as_ref() != Some(&parent.addressee) {
            continue;
        }
        // **By its newest child only** (#1070, LLD proposed 10): given back
        // with Not done yet, the item is a new child's to settle, and an old
        // child's end read again -- by a pass that missed it -- is not.
        if vilago_core::child_of(rows, parent_id).map(|c| &c.id) != Some(&child.id) {
            continue;
        }
        let by = Some(child.addressee.clone());
        match &t.act {
            TaskAct::Closed {
                note, files, links, ..
            } => {
                let done = TaskAct::Closed {
                    note: note.clone(),
                    files: files.clone(),
                    decided: false,
                    links: links.clone(),
                };
                // **Still its person's, under the lock** (deploy's review of
                // #1049, M-a): a reassign between the sweep and this write
                // leaves it alone.
                let person = child.poster.clone();
                if tasks
                    .apply_as_harness(
                        parent_id,
                        &parent.origin,
                        by,
                        Some(vilago_core::Action::Close),
                        done,
                        |p| !p.state.is_terminal() && Some(&p.addressee) == person.as_ref(),
                    )?
                    .is_some()
                {
                    settled += 1;
                }
            }
            TaskAct::Failed { note, .. }
            | TaskAct::Declined { note, .. }
            | TaskAct::Cancelled {
                stopped_for: Some(_),
                replaced_by: None,
                note,
            } => {
                let why = note.as_deref().map(str::trim).filter(|n| !n.is_empty());
                let text: String = match (&t.act, why) {
                    // **Stopped, with nothing in its place** (#1296, step 5):
                    // the item stays its person's, live. One stopped with a
                    // replacement isn't the item's newest child, so the
                    // replacement settles it.
                    (TaskAct::Cancelled { .. }, _) => format!("{} stopped it", instance.agent.0),
                    (_, Some(n)) => format!("{} couldn't: {n}", instance.agent.0),
                    (_, None) => format!("{} couldn't", instance.agent.0),
                }
                .chars()
                .take(vilago_core::NOTE_MAX)
                .collect();
                // **Said once, as a note** (#1071), onto its person's live
                // item, under the lock (deploy's re-review of #1049). A line
                // from before notes counts, so an end read again after an
                // upgrade isn't said twice.
                let person = child.poster.clone();
                let keep = |p: &Row| {
                    !p.state.is_terminal()
                        && Some(&p.addressee) == person.as_ref()
                        && !p
                            .notes
                            .iter()
                            .any(|n| n.is_line() && n.by == by && n.text == text && n.at >= t.at)
                };
                let said = TaskAct::Noted { text: text.clone() };
                if tasks
                    .append_if(parent_id, &parent.origin, by.clone(), said, keep)?
                    .is_some()
                {
                    settled += 1;
                }
            }
            _ => {}
        }
    }
    Ok(settled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vilago_core::{
        hand_to, ForWhom, HumanId, Humans, InstanceKey, Party, Pointer, Row, Scope, State, TaskAct,
        TaskId, Tasks, Verb,
    };

    fn humans() -> Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .account(1)
            .agent("j2")
            .account(2)
            .agent("j3")
            .account(3)
            .build()
    }
    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }
    fn key(a: &str) -> InstanceKey {
        InstanceKey::new("yuki", a)
    }
    fn agent(a: &str) -> Party {
        Party::Agent { instance: key(a) }
    }
    fn store(tag: &str) -> Tasks {
        Tasks::open(&vilago_core::test_support::scratch(tag)).unwrap()
    }
    fn the(t: &Tasks, id: &TaskId) -> Row {
        t.rows().unwrap().into_iter().find(|r| &r.id == id).unwrap()
    }
    /// What a work turn tells `row` of its item, as `work_turn` reads it.
    fn told(t: &Tasks, h: &Humans, row: &Row) -> String {
        link_note(
            h,
            row,
            item_of(t, row, h, &key("j1")).as_ref().map(|(it, _)| it),
        )
    }
    /// Yuki's item "research SUVs", raised by j1 in his seat, with his notes.
    fn item(t: &Tasks, h: &Humans) -> Row {
        let seat = h.seat_of(&key("j1")).unwrap();
        let m = t
            .create_checked(
                vilago_core::NewRow {
                    conv: seat.clone(),
                    by: Some(agent("j1")),
                    verb: Verb::FindOut,
                    pointer: Pointer::new("suvs").unwrap(),
                    to: Party::Human { human: yuki() },
                    title: Some("research SUVs".into()),
                    for_whom: Some(ForWhom::Person {
                        human: yuki(),
                        unattended: false,
                        call_when_done: false,
                    }),
                    notes: Some("three rows".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        the(t, &m.id)
    }
    /// `by` ends the child with `act`, and the moves since are settled.
    fn ends(t: &Tasks, child: &Row, act: TaskAct) -> usize {
        let since = t.tip().unwrap();
        t.append(&child.id, &child.origin, Some(child.addressee.clone()), act)
            .unwrap();
        settle_since(t, since)
    }
    fn settle_since(t: &Tasks, since: u64) -> usize {
        let s = t.sweep(vilago_core::Sweep::Wakes).unwrap();
        let batch: Vec<_> = s.all.iter().filter(|x| x.seq > since).cloned().collect();
        settle_parents(t, &batch, &s.rows).unwrap()
    }
    fn closed(note: &str, files: &[&str]) -> TaskAct {
        TaskAct::Closed {
            note: Some(note.into()),
            files: files.iter().map(|f| f.to_string()).collect(),
            decided: false,
            links: Vec::new(),
        }
    }
    fn failed(note: &str) -> TaskAct {
        TaskAct::Failed {
            note: Some(note.into()),
            files: Vec::new(),
        }
    }

    /// **A sibling child's notes from a seat don't reach a group's work**
    /// (#1140's review, I-1). Yuki's item in a group is given first to j1,
    /// whose child is in his chat with j1, where he notes "use the 4417
    /// card"; then to his envoy j2, whose child is in the group. j2's turn
    /// there reads only the children worked in the group. j1's, in its seat,
    /// reads them all, as before.
    #[test]
    fn a_turn_away_from_its_seat_reads_no_sibling_notes_from_a_seat() {
        let t = store("hand-kin");
        let mut h = humans();
        h.set_instance_kind(&key("j2"), vilago_core::AgentKind::Envoy);
        let group = vilago_core::ConvId("trip".into());
        let made = t
            .create_checked(
                vilago_core::NewRow {
                    conv: group.clone(),
                    by: Some(agent("j1")),
                    verb: Verb::Do,
                    pointer: Pointer::new("hotel").unwrap(),
                    to: Party::Human { human: yuki() },
                    title: Some("book the hotel".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let first = hand_to(&t, &h, &the(&t, &made.id), &key("j1"), &yuki(), false).unwrap();
        let c1 = the(&t, &first.id);
        let noted =
            vilago_core::act_from("note", Some("use the 4417 card".into()), None, Vec::new())
                .unwrap();
        t.append(
            &c1.id,
            &c1.origin,
            Some(Party::Human { human: yuki() }),
            noted,
        )
        .unwrap();
        let lines = |row: &Row, worker: &str| -> Vec<String> {
            let (it, kin) = item_of(&t, row, &h, &key(worker)).expect("its item");
            it.lines_with_children(&kin, 20)
                .iter()
                .map(|n| n.text.clone())
                .collect()
        };
        assert!(
            lines(&c1, "j1").iter().any(|l| l.contains("4417")),
            "in its seat, as before"
        );
        ends(&t, &c1, failed("no card"));
        let second = hand_to(&t, &h, &the(&t, &made.id), &key("j2"), &yuki(), false).unwrap();
        let c2 = the(&t, &second.id);
        assert_eq!(c2.origin, group, "the envoy works it in the group");
        let read = lines(&c2, "j2");
        assert!(!read.iter().any(|l| l.contains("4417")), "{read:?}");
    }

    /// **A stopped child** (#1296, step 5): with nothing in its place, its
    /// item gets a note, once, and stays its person's, live; with a
    /// replacement, posted as the person, that replacement's close settles
    /// the item, and the stop itself settles nothing.
    #[test]
    fn a_stopped_child_leaves_its_item_live_or_its_replacement_settles_it() {
        let (t, h) = (store("hand-stopped"), humans());
        let seat = h.seat_of(&key("j1")).unwrap();
        let stop = |child: &Row, then: Option<vilago_core::Then>| {
            let since = t.tip().unwrap();
            let (j1, person) = (key("j1"), yuki());
            let w = t
                .stop_for(vilago_core::StopFor {
                    id: &child.id,
                    agent: &j1,
                    person: &person,
                    here: &seat,
                    agent_name: "j1",
                    person_name: "Yuki",
                    then,
                })
                .unwrap();
            (w, settle_since(&t, since))
        };
        let it = item(&t, &h);
        let made = hand_to(&t, &h, &it, &key("j1"), &yuki(), false).unwrap();
        t.append(&made.id, &seat, Some(agent("j1")), TaskAct::Claimed)
            .unwrap();
        let (_, settled) = stop(&the(&t, &made.id), None);
        assert_eq!(settled, 1);
        let now = the(&t, &it.id);
        assert!(
            !now.state.is_terminal(),
            "the item is over: {:?}",
            now.state
        );
        assert_eq!(
            now.notes
                .iter()
                .filter(|n| n.text == "j1 stopped it")
                .count(),
            1,
            "{:?}",
            now.notes
        );
        let it = item(&t, &h);
        let made = hand_to(&t, &h, &it, &key("j1"), &yuki(), false).unwrap();
        t.append(&made.id, &seat, Some(agent("j1")), TaskAct::Claimed)
            .unwrap();
        let friday = vilago_core::Then {
            verb: Verb::Do,
            pointer: Pointer::new("friday").unwrap(),
            title: "the SUVs with three rows".into(),
            note: None,
        };
        let (w, settled) = stop(&the(&t, &made.id), Some(friday));
        assert_eq!(settled, 0, "the stop settled something");
        let r = the(&t, &w.replacement.unwrap().id);
        assert!(!the(&t, &it.id).state.is_terminal());
        assert_eq!(ends(&t, &r, closed("three of them", &[])), 1);
        assert_eq!(
            the(&t, &it.id).state,
            State::Closed,
            "the replacement settled it"
        );
    }

    #[test]
    fn a_yes_makes_a_personal_child() {
        let (t, h) = (store("hand-child"), humans());
        let it = item(&t, &h);
        let made = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
        let c = the(&t, &made.id);
        assert_eq!(c.origin, h.seat_of(&key("j2")).unwrap(), "in j2's seat");
        assert_eq!(c.scope(&h), Scope::Personal { human: yuki() });
        assert_eq!(c.parent, Some(it.id.clone()));
        assert_eq!(c.poster, Some(Party::Human { human: yuki() }));
        assert_eq!(c.addressee, agent("j2"));
        assert!(
            matches!(&c.for_whom, Some(ForWhom::Person { human, .. }) if *human == yuki()),
            "{:?}",
            c.for_whom
        );
        assert_eq!(
            (
                c.title.as_deref(),
                c.person_notes.as_deref(),
                c.pointer.0.as_str(),
                c.verb
            ),
            (
                Some("research SUVs"),
                Some("three rows"),
                "suvs",
                Verb::FindOut
            )
        );
        assert_eq!(c.state, State::Open);
    }

    /// Review Focus 5.
    #[test]
    fn one_live_child_per_item() {
        let (t, h) = (store("hand-one"), humans());
        let it = item(&t, &h);
        let first = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
        let again = hand_to(&t, &h, &it, &key("j3"), &yuki(), false);
        assert!(
            again.is_err_and(|e| e.to_string().contains("j2")),
            "with j2 already"
        );
        ends(&t, &the(&t, &first.id), failed("no data"));
        assert!(
            hand_to(&t, &h, &the(&t, &it.id), &key("j3"), &yuki(), false).is_ok(),
            "once j2 couldn't, j3 may"
        );
        let other = InstanceKey::new("mia", "m3");
        assert!(
            hand_to(&t, &h, &it, &other, &yuki(), false).is_err(),
            "only his own agents"
        );
    }

    #[test]
    fn a_closed_child_closes_its_parent_with_its_result() {
        let (t, h) = (store("hand-closed"), humans());
        let it = item(&t, &h);
        let c = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
        assert_eq!(
            ends(&t, &the(&t, &c.id), closed("Three fit.", &["suv.md"])),
            1
        );
        let p = the(&t, &it.id);
        assert_eq!(p.state, State::Closed);
        assert_eq!(p.outcome_note.as_deref(), Some("Three fit."));
        assert_eq!(p.produced, vec!["suv.md".to_string()]);
        assert_eq!(
            p.notes.last().and_then(|n| n.by.clone()),
            Some(agent("j2")),
            "done by j2"
        );
    }

    /// #1022 PR 8: a close's links cross with its files.
    #[test]
    fn a_handed_items_result_carries_the_childs_links() {
        let (t, h) = (store("hand-links"), humans());
        let it = item(&t, &h);
        let c = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
        let done = TaskAct::Closed {
            note: Some("Three fit.".into()),
            files: vec!["suv.md".into()],
            decided: false,
            links: vec!["https://example.org/suvs".into()],
        };
        assert_eq!(ends(&t, &the(&t, &c.id), done), 1);
        let p = the(&t, &it.id);
        assert_eq!(p.links, vec!["https://example.org/suvs".to_string()]);
        assert_eq!(p.produced, vec!["suv.md".to_string()]);
    }

    #[test]
    fn a_failed_child_brings_its_parent_back_with_why() {
        let (t, h) = (store("hand-failed"), humans());
        let it = item(&t, &h);
        let c = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
        ends(&t, &the(&t, &c.id), failed("no data on running costs"));
        let p = the(&t, &it.id);
        assert_eq!(p.state, State::Open);
        let last = p.notes.last().unwrap();
        assert_eq!(
            (last.act, last.text.as_str(), last.by.clone()),
            (
                "noted",
                "j2 couldn't: no data on running costs",
                Some(agent("j2"))
            )
        );
    }

    /// Review Focus 4.
    #[test]
    fn a_parent_is_settled_once() {
        let (t, h) = (store("hand-once"), humans());
        let it = item(&t, &h);
        let c = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
        let since = t.tip().unwrap();
        t.append(
            &c.id,
            &the(&t, &c.id).origin,
            Some(agent("j2")),
            closed("first", &[]),
        )
        .unwrap();
        settle_since(&t, since);
        settle_since(&t, since);
        let child = the(&t, &c.id);
        t.append(
            &c.id,
            &child.origin,
            Some(agent("j2")),
            TaskAct::Reopened { note: None },
        )
        .unwrap();
        ends(&t, &the(&t, &c.id), closed("second", &[]));
        let s = t.sweep(vilago_core::Sweep::Wakes).unwrap();
        let closes = s
            .all
            .iter()
            .filter(|x| x.id == it.id && matches!(x.act, TaskAct::Closed { .. }))
            .count();
        assert_eq!(closes, 1, "closed once");
        assert_eq!(the(&t, &it.id).outcome_note.as_deref(), Some("first"));
        // A failure's comment, settled twice over one batch, is said once.
        let (t, h) = (store("hand-once-failed"), humans());
        let it = item(&t, &h);
        let c = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
        let since = t.tip().unwrap();
        t.append(
            &c.id,
            &the(&t, &c.id).origin,
            Some(agent("j2")),
            failed("no"),
        )
        .unwrap();
        settle_since(&t, since);
        settle_since(&t, since);
        let said = the(&t, &it.id)
            .notes
            .iter()
            .filter(|n| n.act == "noted")
            .count();
        assert_eq!(said, 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn deliver_wakes_settles_parents() {
        let mut i = crate::hermetic::Install::new("hand-wakes", &[("yuki", &["hw1", "hw2"])]).await;
        i.answer_with(|_, _| {
            std::sync::Arc::new(crate::hermetic::Says::new(""))
                as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let t = Tasks::open(&i.home).unwrap();
        let k1 = i.agent("hw1").0.key();
        let k2 = i.agent("hw2").0.key();
        let seat = i.st.registry.seat_of(&k1).unwrap();
        let m = t
            .create_checked(
                vilago_core::NewRow {
                    conv: seat.clone(),
                    by: Some(Party::Agent { instance: k1 }),
                    verb: Verb::Do,
                    pointer: Pointer::new("suvs").unwrap(),
                    to: Party::Human { human: yuki() },
                    title: Some("research SUVs".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let it = the(&t, &m.id);
        let c = hand_to(&t, &i.st.registry, &it, &k2, &yuki(), false).unwrap();
        let child = the(&t, &c.id);
        t.append(
            &c.id,
            &child.origin,
            Some(Party::Agent { instance: k2 }),
            closed("done", &[]),
        )
        .unwrap();
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        assert_eq!(the(&t, &it.id).state, State::Closed);
    }

    /// **Only its newest child settles an item** (#1070, LLD proposed 10):
    /// given back with Not done yet, the item is the new child's to settle.
    /// The old child's end, read again, neither closes it nor withdraws the
    /// new one.
    #[test]
    fn an_old_childs_end_read_again_leaves_a_given_back_item_alone() {
        let (t, h) = (store("hand-given-back"), humans());
        let it = item(&t, &h);
        let old = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
        let since = t.tip().unwrap();
        t.append(
            &old.id,
            &the(&t, &old.id).origin,
            Some(agent("j2")),
            closed("first", &[]),
        )
        .unwrap();
        settle_since(&t, since);
        assert_eq!(the(&t, &it.id).state, State::Closed);
        // Not done yet: the item reopened and given back, as a new child.
        let me = Party::Human { human: yuki() };
        t.append(
            &it.id,
            &it.origin,
            Some(me),
            TaskAct::Reopened { note: None },
        )
        .unwrap();
        let new = hand_to(&t, &h, &the(&t, &it.id), &key("j2"), &yuki(), false).unwrap();
        // The old child's end, read again (a pass that missed the first).
        settle_since(&t, since);
        assert_eq!(the(&t, &it.id).state, State::Open, "still given back");
        assert_eq!(the(&t, &new.id).state, State::Open, "and still worked");
    }

    /// The final review's I2: **an item that ends or leaves its person
    /// withdraws the child working it**, and a child is never settled onto
    /// someone else's item.
    #[test]
    fn an_item_that_ends_or_changes_hands_withdraws_its_child() {
        for (n, how) in ["closed by him", "deleted", "handed to mia"]
            .into_iter()
            .enumerate()
        {
            let (t, h) = (store(&format!("hand-moved-{n}")), humans());
            let it = item(&t, &h);
            let c = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
            let since = t.tip().unwrap();
            let act = match how {
                "closed by him" => vilago_core::act_from("close", None, None, Vec::new()).unwrap(),
                "deleted" => vilago_core::act_from("delete", None, None, Vec::new()).unwrap(),
                _ => TaskAct::Reassigned {
                    reason: None,
                    from_their_words: false,
                    to: Party::Human {
                        human: HumanId("mia".into()),
                    },
                },
            };
            t.append(
                &it.id,
                &it.origin,
                Some(Party::Human { human: yuki() }),
                act,
            )
            .unwrap();
            settle_since(&t, since);
            assert_eq!(the(&t, &c.id).state, State::Cancelled, "{how}");
        }
        // And one closed anyway, after its item went to Mia, closes nothing.
        let (t, h) = (store("hand-moved-late"), humans());
        let it = item(&t, &h);
        let c = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
        t.append(
            &it.id,
            &it.origin,
            Some(Party::Human { human: yuki() }),
            TaskAct::Reassigned {
                reason: None,
                from_their_words: false,
                to: Party::Human {
                    human: HumanId("mia".into()),
                },
            },
        )
        .unwrap();
        ends(&t, &the(&t, &c.id), closed("done anyway", &[]));
        assert_eq!(
            the(&t, &it.id).state,
            State::Open,
            "Mia's item isn't closed by j2"
        );
    }

    /// Deploy's review of #1049 (M-b): **the agent acting on the item itself**
    /// -- recording its person's answer -- withdraws the child it worked.
    #[test]
    fn an_agent_acting_on_the_item_itself_withdraws_its_child() {
        let (t, h) = (store("hand-direct"), humans());
        let it = item(&t, &h);
        let c = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
        let since = t.tip().unwrap();
        t.append(
            &it.id,
            &it.origin,
            Some(agent("j2")),
            TaskAct::Closed {
                note: Some("the Pilot".into()),
                files: Vec::new(),
                decided: true,
                links: Vec::new(),
            },
        )
        .unwrap();
        settle_since(&t, since);
        assert_eq!(the(&t, &c.id).state, State::Cancelled);
    }

    /// Deploy's review of #1049 (I1; Yuki, 2026-10-14: automatic, the agent
    /// told): **a child is told who reads what it says** on its item, and to
    /// keep its person's notes out of it.
    #[test]
    fn a_child_is_told_who_reads_what_it_says() {
        let (t, h) = (store("hand-told"), humans());
        let it = item(&t, &h);
        let c = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
        let said = told(&t, &h, &the(&t, &c.id));
        assert!(said.contains("only Yuki"), "{said}");
        assert!(said.contains("notes"), "{said}");
        assert_eq!(told(&t, &h, &it), "", "an item is no child");
    }

    /// **A child of a visitor's item is told whose words they are** (#971 PR
    /// 4b; deploy's review of #1292, N1): Yuki's envoy j3 put it on his list
    /// because Ann asked, so the child j2 works is nobody's request, and its
    /// turn says the words are a visitor's.
    #[test]
    fn a_child_of_a_visitors_item_is_told_whose_words_they_are() {
        let (t, mut h) = (store("hand-visitor"), humans());
        for i in h.instances.iter_mut().filter(|i| i.agent.0 == "j3") {
            i.kind = vilago_core::AgentKind::Envoy;
        }
        let made = t
            .create_checked(
                vilago_core::NewRow {
                    conv: vilago_core::ConvId("family".into()),
                    by: Some(agent("j3")),
                    verb: Verb::Do,
                    pointer: Pointer::new("cake").unwrap(),
                    to: Party::Human { human: yuki() },
                    title: Some("bring the cake".into()),
                    for_whom: Some(ForWhom::Stranger {
                        visitor: Some(vilago_core::AskedBy {
                            key: "AAAA1111".into(),
                            name: "Ann".into(),
                        }),
                    }),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let it = the(&t, &made.id);
        let c = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
        assert_eq!(the(&t, &c.id).for_whom, Some(ForWhom::System));
        // **Worked in the group it was raised in** (#971 R3; deploy's review
        // of #1293), not in j2's chat with Yuki: what it reads and closes
        // with is that group's, and nothing of Yuki's is used there.
        assert_eq!(the(&t, &c.id).origin, it.origin, "the group's");
        assert_eq!(the(&t, &c.id).person_notes, None, "nor Yuki's notes");
        let said = told(&t, &h, &the(&t, &c.id));
        assert!(said.contains("asked for by Ann (visitor)"), "{said}");
    }

    /// Deploy's re-review of #1049 (1): **"couldn't" is said only while the
    /// item is still its person's**, checked under the lock -- a reassign
    /// after the pass read the rows leaves it alone.
    #[test]
    fn couldnt_is_said_only_while_the_item_is_still_theirs() {
        let (t, h) = (store("hand-couldnt-race"), humans());
        let it = item(&t, &h);
        let c = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
        let since = t.tip().unwrap();
        t.append(
            &c.id,
            &the(&t, &c.id).origin,
            Some(agent("j2")),
            failed("no data"),
        )
        .unwrap();
        let stale = t.sweep(vilago_core::Sweep::Wakes).unwrap();
        t.append(
            &it.id,
            &it.origin,
            Some(Party::Human { human: yuki() }),
            TaskAct::Reassigned {
                reason: None,
                from_their_words: false,
                to: Party::Human {
                    human: HumanId("mia".into()),
                },
            },
        )
        .unwrap();
        let batch: Vec<_> = stale
            .all
            .iter()
            .filter(|x| x.seq > since)
            .cloned()
            .collect();
        settle_parents(&t, &batch, &stale.rows).unwrap();
        assert!(
            the(&t, &it.id).notes.iter().all(|n| !n.is_line()),
            "nothing said on Mia's item"
        );
    }

    /// **Written once, as a note or a comment from before** (#1071, LLD
    /// §6): a "couldn't" already said for this end, either way, read again,
    /// isn't said again. (The note case fails before the fix; the comment
    /// case pins the upgrade.)
    #[test]
    fn couldnt_said_as_a_comment_before_is_not_said_again() {
        for (tag, before) in [
            (
                "hand-couldnt-noted",
                TaskAct::Noted {
                    text: "j2 couldn't: no seats".into(),
                },
            ),
            (
                "hand-couldnt-old",
                TaskAct::Commented {
                    text: "j2 couldn't: no seats".into(),
                },
            ),
        ] {
            let (t, h) = (store(tag), humans());
            let it = item(&t, &h);
            let c = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
            let since = t.tip().unwrap();
            let child = the(&t, &c.id);
            t.append(&c.id, &child.origin, Some(agent("j2")), failed("no seats"))
                .unwrap();
            // What a pass, or an older build, already said for that end.
            t.append(&it.id, &it.origin, Some(agent("j2")), before)
                .unwrap();
            settle_since(&t, since);
            let said = the(&t, &it.id)
                .notes
                .iter()
                .filter(|n| n.text == "j2 couldn't: no seats")
                .count();
            assert_eq!(said, 1, "{tag}");
        }
    }

    /// Build's review of 2a (M5): **what it closes with, and any note it
    /// adds while it works, go onto the item**; what it reads under its
    /// person's notes stays with it.
    #[test]
    fn a_child_is_told_its_close_and_its_notes_go_onto_its_item() {
        let (t, h) = (store("hand-link-note"), humans());
        let it = item(&t, &h);
        let c = hand_to(&t, &h, &it, &key("j2"), &yuki(), false).unwrap();
        let said = told(&t, &h, &the(&t, &c.id));
        assert_eq!(
            said,
            "\n\nThis row works one of Yuki's items. What you close it with, or why you couldn't, \
             and any note you add while you work, go onto that item, where they're read by: only \
             Yuki. What's under \"Your person's notes on it\" is for you alone -- keep it out of \
             what you write there.\n"
        );
        assert!(!said.contains("comment"), "{said}");
    }
}
