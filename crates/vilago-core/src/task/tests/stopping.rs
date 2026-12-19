use super::*;
use crate::ids::{ConvId, InstanceKey};

fn yuki() -> HumanId {
    HumanId("yuki".into())
}

fn agent(a: &str) -> Party {
    Party::Agent {
        instance: InstanceKey::new("yuki", a),
    }
}

/// Yuki's one-to-one with j1, where the stop is made.
fn dm() -> ConvId {
    ConvId::direct("j1@x", "yuki@x")
}

fn store(tag: &str) -> Tasks {
    Tasks::open(&crate::test_support::scratch(tag)).unwrap()
}

/// A row `to` is working, for `whom`, in `conv`: posted by `by`, with
/// `parent` and `after`.
fn running(
    t: &Tasks,
    conv: &ConvId,
    by: Party,
    to: Party,
    whom: &str,
    parent: Option<TaskId>,
    after: Vec<TaskId>,
) -> TaskId {
    let id = t
        .create_checked(
            NewRow {
                conv: conv.clone(),
                by: Some(by),
                verb: Verb::Do,
                pointer: Pointer::new("docs/report.md").unwrap(),
                to: to.clone(),
                note: Some("its note".into()),
                after,
                title: Some("the report".into()),
                for_whom: Some(ForWhom::Person {
                    human: HumanId(whom.into()),
                    unattended: true,
                    call_when_done: true,
                }),
                parent,
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap()
        .id;
    t.append(&id, conv, Some(to), TaskAct::Claimed).unwrap();
    id
}

/// What they want now.
fn friday() -> Then {
    Then {
        verb: Verb::Do,
        pointer: Pointer::new("friday.md").unwrap(),
        title: "book Friday".into(),
        note: Some("FRIDAYMARKER".into()),
    }
}

/// j1 stops `id` for Yuki, from their one-to-one.
fn stop_it(t: &Tasks, id: &TaskId, then: Option<Then>) -> anyhow::Result<StopWrote> {
    let (j1, person, here) = (InstanceKey::new("yuki", "j1"), yuki(), dm());
    t.stop_for(StopFor {
        id,
        agent: &j1,
        person: &person,
        here: &here,
        agent_name: "j1",
        person_name: "Yuki",
        then,
    })
}

fn refusal(r: anyhow::Result<StopWrote>) -> StopRefused {
    r.expect_err("the stop was written")
        .downcast::<StopRefused>()
        .expect("a refusal")
}

/// **What they want now isn't a second open row** (deploy's review of
/// #1324, N4): an open row of j1's in Yuki's one-to-one already asks for
/// Friday, so the stop with `then` is refused, and nothing is written. The
/// row being stopped doesn't count, though it is open and asks the same.
#[test]
fn then_is_refused_when_an_open_row_already_asks_it() {
    let t = store("stop-dup");
    let room = ConvId("room1".into());
    let id = running(
        &t,
        &room,
        agent("j1"),
        agent("j1"),
        "yuki",
        None,
        Vec::new(),
    );
    let open = t
        .create(NewRow {
            conv: dm(),
            by: Some(agent("j1")),
            verb: Verb::Do,
            pointer: friday().pointer,
            to: agent("j1"),
            ..Default::default()
        })
        .unwrap()
        .id;
    let tip = t.tip().unwrap();
    assert!(matches!(
        refusal(stop_it(&t, &id, Some(friday()))),
        StopRefused::Duplicate(d) if d == open
    ));
    assert_eq!(t.tip().unwrap(), tip, "something was written");
    let here = running(
        &t,
        &dm(),
        agent("j1"),
        agent("j1"),
        "yuki",
        None,
        Vec::new(),
    );
    let same = Then {
        pointer: Pointer::new("docs/report.md").unwrap(),
        ..friday()
    };
    stop_it(&t, &here, Some(same)).expect("the row being stopped counted as a duplicate");
}

/// **A stop and what replaces it are one write**: the replacement first,
/// in their one-to-one, for Yuki and attended; then the stop, the
/// harness's note, naming it.
#[test]
fn a_stop_and_its_replacement_are_one_write() {
    let t = store("stop-one-write");
    let room = ConvId("room1".into());
    let id = running(
        &t,
        &room,
        agent("j1"),
        agent("j1"),
        "yuki",
        None,
        Vec::new(),
    );
    let tip = t.tip().unwrap();
    let w = stop_it(&t, &id, Some(friday())).unwrap();
    assert_eq!(t.tip().unwrap(), tip + 2, "two lines, and nothing else");
    let r = w.replacement.expect("a replacement");
    assert_eq!((r.seq, w.stopped.seq), (tip + 1, tip + 2));
    assert_eq!(
        w.stopped.act,
        TaskAct::Cancelled {
            note: Some("j1 stopped it for Yuki".into()),
            stopped_for: Some(yuki()),
            replaced_by: Some(r.id.clone()),
        }
    );
    assert_eq!(
        (w.stopped.conv.clone(), w.stopped.by.clone()),
        (dm(), Some(agent("j1")))
    );
    let made = t.row(&r.id).unwrap().unwrap();
    assert_eq!(made.origin, dm(), "raised in their one-to-one");
    assert_eq!(
        (made.poster, made.addressee),
        (Some(agent("j1")), agent("j1"))
    );
    assert_eq!(made.title.as_deref(), Some("book Friday"));
    assert_eq!(made.ask_note.as_deref(), Some("FRIDAYMARKER"));
    assert_eq!(
        made.for_whom,
        Some(ForWhom::Person {
            human: yuki(),
            unattended: false,
            call_when_done: true,
        }),
        "for Yuki, who asked in person"
    );
    assert_eq!(
        (made.state, made.parent, made.titled_by),
        (State::Open, None, None)
    );
    let stopped = t.row(&id).unwrap().unwrap();
    assert_eq!(stopped.state, State::Cancelled);
    assert_eq!(
        stopped.stopped,
        Some(Stopped {
            for_whom: yuki(),
            replaced_by: Some(r.id.clone()),
        })
    );
    assert!(w.kept_waiting.is_empty());
    assert!(
        !stopped
            .notes
            .iter()
            .any(|n| n.text.contains("FRIDAYMARKER")),
        "their words went onto the stopped row"
    );
    // Without `then`: the stop, alone.
    let other = running(
        &t,
        &room,
        agent("j1"),
        agent("j1"),
        "yuki",
        None,
        Vec::new(),
    );
    let tip = t.tip().unwrap();
    let w = stop_it(&t, &other, None).unwrap();
    assert_eq!(t.tip().unwrap(), tip + 1);
    assert!(w.replacement.is_none());
    assert_eq!(
        t.row(&other).unwrap().unwrap().stopped,
        Some(Stopped {
            for_whom: yuki(),
            replaced_by: None,
        })
    );
}

/// **A child's replacement is posted as its person**, the item's child,
/// and titled by the agent; whoever posted the stopped row, an agent's
/// own or another agent's, the replacement is the agent's own.
#[test]
fn a_childs_replacement_is_posted_as_its_person() {
    let t = store("stop-child");
    let room = ConvId("room1".into());
    let item = t
        .create(NewRow {
            conv: room.clone(),
            by: Some(Party::Human { human: yuki() }),
            verb: Verb::Do,
            pointer: Pointer::new("report").unwrap(),
            to: Party::Human { human: yuki() },
            ..Default::default()
        })
        .unwrap()
        .id;
    let child = running(
        &t,
        &dm(),
        Party::Human { human: yuki() },
        agent("j1"),
        "yuki",
        Some(item.clone()),
        Vec::new(),
    );
    let r = stop_it(&t, &child, Some(friday()))
        .unwrap()
        .replacement
        .unwrap();
    let made = t.row(&r.id).unwrap().unwrap();
    assert_eq!(made.poster, Some(Party::Human { human: yuki() }));
    assert_eq!(made.parent, Some(item.clone()));
    assert_eq!(made.titled_by, Some(agent("j1")));
    assert_eq!(
        child_of(&t.rows().unwrap(), &item).map(|c| c.id.clone()),
        Some(r.id),
        "the item's newest child"
    );
    let asked = running(
        &t,
        &room,
        agent("j2"),
        agent("j1"),
        "yuki",
        None,
        Vec::new(),
    );
    // Another ask than the first replacement's, which is still open.
    let saturday = Then {
        pointer: Pointer::new("saturday.md").unwrap(),
        ..friday()
    };
    let r = stop_it(&t, &asked, Some(saturday))
        .unwrap()
        .replacement
        .unwrap();
    assert_eq!(t.row(&r.id).unwrap().unwrap().poster, Some(agent("j1")));
}

/// **A close that lands first refuses the stop and leaves nothing**,
/// with `then` or without: no replacement raised for a row that closed.
#[test]
fn a_close_that_lands_first_refuses_the_stop_and_leaves_nothing() {
    let t = store("stop-race");
    let room = ConvId("room1".into());
    let id = running(
        &t,
        &room,
        agent("j1"),
        agent("j1"),
        "yuki",
        None,
        Vec::new(),
    );
    t.append(
        &id,
        &room,
        Some(agent("j1")),
        TaskAct::Closed {
            note: Some("done".into()),
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        },
    )
    .unwrap();
    let tip = t.tip().unwrap();
    for then in [Some(friday()), None] {
        assert_eq!(
            refusal(stop_it(&t, &id, then)),
            StopRefused::NotRunning(State::Closed)
        );
    }
    assert_eq!(t.tip().unwrap(), tip, "something was written");
    assert_eq!(
        t.row(&id).unwrap().unwrap().state,
        State::Closed,
        "the close stands"
    );
}

/// **Only its own running work for its person**: not a row for Mia, not
/// another agent's, and not one that hasn't started.
#[test]
fn only_its_own_running_work_for_its_person_is_stopped() {
    let t = store("stop-whose");
    let room = ConvId("room1".into());
    let mias = running(&t, &room, agent("j1"), agent("j1"), "mia", None, Vec::new());
    let j2s = running(
        &t,
        &room,
        agent("j2"),
        agent("j2"),
        "yuki",
        None,
        Vec::new(),
    );
    let tip = t.tip().unwrap();
    assert_eq!(refusal(stop_it(&t, &mias, None)), StopRefused::NotTheirs);
    assert_eq!(refusal(stop_it(&t, &j2s, None)), StopRefused::NotTheirs);
    assert_eq!(
        refusal(stop_it(&t, &TaskId("t999".into()), None)),
        StopRefused::NoSuchRow
    );
    let open = t
        .create_checked(
            NewRow {
                conv: room.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("x").unwrap(),
                to: agent("j1"),
                for_whom: Some(ForWhom::Person {
                    human: yuki(),
                    unattended: false,
                    call_when_done: false,
                }),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap()
        .id;
    let tip_open = t.tip().unwrap();
    assert_eq!(
        refusal(stop_it(&t, &open, Some(friday()))),
        StopRefused::NotRunning(State::Open)
    );
    assert_eq!((tip + 1, t.tip().unwrap()), (tip_open, tip_open));
}

/// **Without `then`, a row somebody else asked for that waits on it
/// refuses the stop**, naming it and who asked; with `then` it follows
/// the replacement. **A row the agent asked for itself stays waiting**,
/// with the harness's note.
#[test]
fn without_then_a_row_somebody_else_asked_for_refuses_and_its_own_stays_waiting() {
    let t = store("stop-waiters");
    let room = ConvId("room1".into());
    let id = running(
        &t,
        &room,
        agent("j1"),
        agent("j1"),
        "yuki",
        None,
        Vec::new(),
    );
    let theirs = running(
        &t,
        &room,
        agent("j2"),
        agent("j2"),
        "yuki",
        None,
        vec![id.clone()],
    );
    let tip = t.tip().unwrap();
    assert_eq!(
        refusal(stop_it(&t, &id, None)),
        StopRefused::WaitedOn(vec![(theirs.clone(), Some(agent("j2")))])
    );
    assert_eq!(t.tip().unwrap(), tip);
    let r = stop_it(&t, &id, Some(friday())).unwrap();
    assert!(r.kept_waiting.is_empty());
    assert_eq!(
        crate::waiting_on(&theirs, &t.all().unwrap(), &t.rows().unwrap()),
        vec![r.replacement.unwrap().id],
        "it waits on the replacement"
    );

    let next = running(
        &t,
        &room,
        agent("j1"),
        agent("j1"),
        "yuki",
        None,
        Vec::new(),
    );
    let mine = running(
        &t,
        &room,
        agent("j1"),
        agent("j3"),
        "yuki",
        None,
        vec![next.clone()],
    );
    let w = stop_it(&t, &next, None).unwrap();
    assert_eq!(w.kept_waiting, vec![mine.clone()]);
    let waits = t.row(&mine).unwrap().unwrap();
    let said = waits.notes.last().unwrap();
    assert_eq!(
        (said.by.clone(), said.text.as_str()),
        (
            None,
            format!("waits on #{}, which j1 stopped for Yuki", next.0).as_str()
        )
    );
    assert_eq!(
        crate::named_waits(&mine, &t.all().unwrap(), &t.rows().unwrap()),
        vec![next],
        "it stays waiting"
    );
}

/// **No card's tap stops anything**: `authorize`'s `stop` admits only
/// the agent working it, on an agent's row, and `act_from` builds none.
#[test]
fn only_the_agent_working_it_may_stop_it_and_no_card_can() {
    let t = store("stop-authorize");
    let room = ConvId("room1".into());
    let id = running(
        &t,
        &room,
        Party::Human { human: yuki() },
        agent("j1"),
        "yuki",
        None,
        Vec::new(),
    );
    let row = t.row(&id).unwrap().unwrap();
    assert!(authorize(&row, &agent("j1"), "stop").is_ok());
    assert!(
        authorize(&row, &agent("j2"), "stop").is_err(),
        "another agent"
    );
    assert!(
        authorize(&row, &Party::Human { human: yuki() }, "stop").is_err(),
        "its person, from a card"
    );
    let item = t
        .create(NewRow {
            conv: room.clone(),
            by: Some(agent("j1")),
            verb: Verb::Do,
            pointer: Pointer::new("y").unwrap(),
            to: Party::Human { human: yuki() },
            ..Default::default()
        })
        .unwrap()
        .id;
    let item = t.row(&item).unwrap().unwrap();
    assert!(authorize(&item, &Party::Human { human: yuki() }, "stop").is_err());
    assert!(act_from("stop", None, None, Vec::new()).is_err());
    // **Nor an approval**, which only its person's answer settles.
    let mut approval = row.clone();
    approval.approval = Some("installs:1".into());
    assert!(authorize(&approval, &agent("j1"), "stop").is_err());
}

/// **Nothing comes back after a stop**: it wakes nobody, and a restart
/// neither works it again nor hands it out. The stranded sweep asks only
/// of the rows these two return (`work::sweep_stranded_rows`).
#[test]
fn nothing_comes_back_after_a_stop() {
    let t = store("stop-after");
    let room = ConvId("room1".into());
    let id = running(
        &t,
        &room,
        agent("j1"),
        agent("j1"),
        "yuki",
        None,
        Vec::new(),
    );
    let w = stop_it(&t, &id, None).unwrap();
    let (all, rows) = (t.all().unwrap(), t.rows().unwrap());
    assert!(crate::wakes_for(std::slice::from_ref(&w.stopped), &rows).is_empty());
    let (again, enough) = crate::orphaned_claims(&all, &rows);
    assert!(
        !again.contains(&id) && !enough.contains(&id),
        "re-run at boot"
    );
    assert!(
        !crate::unhanded(&all, &rows).contains(&id),
        "handed out again"
    );
}

/// **A stop is said as one, and a reopen clears it**.
#[test]
fn a_stop_is_said_as_one_and_a_reopen_clears_it() {
    let t = store("stop-fold");
    let room = ConvId("room1".into());
    let id = running(
        &t,
        &room,
        agent("j1"),
        agent("j1"),
        "yuki",
        None,
        Vec::new(),
    );
    let w = stop_it(&t, &id, None).unwrap();
    assert!(w.stopped.act.is_a_stop());
    assert!(!TaskAct::cancelled(None).is_a_stop());
    assert_eq!(w.stopped.act.said(), "stopped");
    assert_eq!(TaskAct::cancelled(None).said(), "withdrew");
    // **An end after it keeps it** (deploy's review of #1324, H2): a
    // stale withdraw, as a card's would be.
    let kept = t.row(&id).unwrap().unwrap().stopped;
    assert!(kept.is_some());
    t.append(
        &id,
        &room,
        Some(Party::Human { human: yuki() }),
        TaskAct::cancelled(None),
    )
    .unwrap();
    assert_eq!(
        t.row(&id).unwrap().unwrap().stopped,
        kept,
        "a withdraw after the stop erased it"
    );
    t.append(
        &id,
        &room,
        Some(Party::Human { human: yuki() }),
        TaskAct::Reopened { note: None },
    )
    .unwrap();
    assert_eq!(t.row(&id).unwrap().unwrap().stopped, None);
}
