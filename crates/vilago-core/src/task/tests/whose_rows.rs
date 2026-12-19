use super::*;
use crate::ids::{ConvId, InstanceKey};

fn reg() -> crate::Humans {
    crate::test_support::HumansBuilder::new()
        .person("yuki")
        .agent("j1")
        .person("mia")
        .agent("m3")
        .account(3)
        .build()
}

fn agent(p: &str, a: &str) -> Party {
    Party::Agent {
        instance: InstanceKey::new(p, a),
    }
}

fn person(h: &str) -> Option<ForWhom> {
    Some(ForWhom::Person {
        human: HumanId(h.into()),
        unattended: false,
        call_when_done: false,
    })
}

/// A row raised in `room` by `poster` for `to`, for `for_whom`.
fn row(room: &str, poster: Party, to: Party, for_whom: Option<ForWhom>) -> Row {
    let t = Tasks::open(&crate::test_support::scratch("vilagowhoserows")).unwrap();
    t.create_checked(
        NewRow {
            conv: ConvId(room.into()),
            by: Some(poster),
            verb: Verb::Do,
            pointer: Pointer::new("x.md").unwrap(),
            to,
            for_whom,
            ..Default::default()
        },
        |_| Ok(()),
    )
    .unwrap();
    t.rows().unwrap().remove(0)
}

fn both() -> Vec<HumanId> {
    vec![HumanId("yuki".into()), HumanId("mia".into())]
}

/// **"Unattended" is cleared by the person's own act, and by nobody
/// else's** (#915): a row a fired job raised stays unattended while agents
/// move it, and stops being so once its person acts on it.
#[test]
fn the_persons_own_act_clears_unattended() {
    let t = Tasks::open(&crate::test_support::scratch("unattended-clears")).unwrap();
    let crew = crate::ids::ConvId("crew".into());
    let yuki = HumanId("yuki".into());
    let made = t
        .create_checked(
            NewRow {
                conv: crew.clone(),
                by: Some(agent("yuki", "j1")),
                verb: Verb::Do,
                pointer: Pointer::new("x.md").unwrap(),
                to: agent("yuki", "j1"),
                for_whom: Some(ForWhom::Person {
                    human: yuki.clone(),
                    unattended: true,
                    call_when_done: false,
                }),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
    let unattended = || {
        matches!(
            t.row(&made.id).unwrap().unwrap().for_whom,
            Some(ForWhom::Person {
                unattended: true,
                call_when_done: false,
                ..
            })
        )
    };
    assert!(unattended());
    // Unless it has ended (#1630): who acts is this test's, not the table.
    let unless_ended = |now: &Row| !now.state.is_terminal();
    t.apply_as_harness(
        &made.id,
        &crew,
        Some(agent("yuki", "j1")),
        None,
        TaskAct::Claimed,
        unless_ended,
    )
    .unwrap();
    assert!(unattended(), "an agent's act is not the person being there");
    t.apply_as_harness(
        &made.id,
        &crew,
        Some(Party::Human { human: yuki }),
        None,
        TaskAct::Claimed,
        unless_ended,
    )
    .unwrap();
    assert!(!unattended(), "the person's own act clears it");
}

/// **A row is finished once** (#840): the harness's write, unless the row has
/// ended (#1630, as `append_unless_terminal` was), writes the first close
/// and leaves a finished row as it is.
#[test]
fn a_finished_row_is_finished_once() {
    let t = Tasks::open(&crate::test_support::scratch("finish-once")).unwrap();
    let crew = crate::ids::ConvId("crew".into());
    let made = t
        .create(NewRow {
            conv: crew.clone(),
            verb: Verb::Do,
            pointer: Pointer::new("x").unwrap(),
            to: Party::Human {
                human: HumanId("yuki".into()),
            },
            ..Default::default()
        })
        .unwrap();
    let close = || TaskAct::Closed {
        note: Some("allowed".into()),
        files: Vec::new(),
        decided: true,
        links: Vec::new(),
    };
    let close_it = || {
        t.apply_as_harness(
            &made.id,
            &crew,
            None,
            Some(Action::Decide),
            close(),
            |now| !now.state.is_terminal(),
        )
        .unwrap()
    };
    assert!(close_it().is_some());
    assert!(close_it().is_none(), "finished already");
    assert_eq!(t.all().unwrap().len(), 2, "one create, one close");
}

/// **An approval row is seen as any row is** (#840 PR 2b): by its
/// poster, its addressee, and the room it was asked in. Who may DECIDE it
/// is a different question, answered by the harness (`approval.decide`)
/// and nobody's act (`authorize` locks it).
#[test]
fn an_approval_row_is_seen_as_any_row_is() {
    let t = Tasks::open(&crate::test_support::scratch("approval-unseen")).unwrap();
    let crew = crate::ids::ConvId("crew".into());
    let j1 = Party::Agent {
        instance: crate::ids::InstanceKey::new("yuki", "j1"),
    };
    let yuki = Party::Human {
        human: HumanId("yuki".into()),
    };
    t.create_checked(
        NewRow {
            conv: crew.clone(),
            by: Some(j1.clone()),
            verb: Verb::Decide,
            pointer: Pointer::new("ripgrep").unwrap(),
            to: yuki.clone(),
            title: Some("install ripgrep".into()),
            for_whom: Some(ForWhom::Person {
                human: HumanId("yuki".into()),
                unattended: false,
                call_when_done: false,
            }),
            approval: Some("installs:1".into()),
            ..Default::default()
        },
        |_| Ok(()),
    )
    .unwrap();
    let row = t.rows().unwrap().remove(0);
    let names = crate::Humans::default();
    let here: std::collections::BTreeSet<_> = [crew.clone()].into_iter().collect();
    assert!(may_see(&row, &j1, &here, &names), "its poster");
    assert!(may_see(&row, &yuki, &here, &names), "its addressee");
    assert!(
        all_may_see(&row, &crew, &[HumanId("yuki".into())], &names),
        "the room it was asked in"
    );
}

/// **Family's card leaves out Mia's private row that m3 touched there**:
/// raised in Mia's one-to-one, for Mia, between her agents, Yuki may not
/// see it. A row raised in Family, or one that is Yuki's and Mia's both
/// ways, is on it.
#[test]
fn a_group_card_carries_only_rows_everyone_there_may_see() {
    let (r, family) = (reg(), ConvId("family".into()));
    let private = row(
        "mia-1to1",
        agent("mia", "m3"),
        agent("mia", "m3"),
        person("mia"),
    );
    assert!(!all_may_see(&private, &family, &both(), &r));
    assert!(
        all_may_see(&private, &family, &[HumanId("mia".into())], &r),
        "Mia alone"
    );
    let raised_here = row(
        "family",
        agent("mia", "m3"),
        agent("mia", "m3"),
        person("mia"),
    );
    assert!(all_may_see(&raised_here, &family, &both(), &r));
    let across = row(
        "yuki-1to1",
        agent("yuki", "j1"),
        agent("mia", "m3"),
        person("yuki"),
    );
    assert!(
        all_may_see(&across, &family, &both(), &r),
        "j1 asked m3 for Yuki"
    );
}

/// One person: every row passes, as before.
#[test]
fn with_one_person_every_row_passes() {
    let mut r = crate::Humans::default();
    r.add_human("yuki", "Yuki", "yuki@x");
    let elsewhere = row("yuki-1to1", agent("yuki", "j1"), agent("yuki", "j2"), None);
    assert!(all_may_see(
        &elsewhere,
        &ConvId("crew".into()),
        &[HumanId("yuki".into())],
        &r
    ));
}

/// **An asked row waits, wakes nobody, and opens on its person's yes**
/// (#689); until then nobody but its poster's cancel acts on it.
#[test]
fn an_asked_row_waits_for_its_persons_yes() {
    let t = Tasks::open(&crate::test_support::scratch("vilagoasked")).unwrap();
    let conv = ConvId("yuki-1to1".into());
    let made = t
        .create_checked(
            NewRow {
                conv: conv.clone(),
                by: Some(agent("yuki", "j1")),
                verb: Verb::Do,
                pointer: Pointer::new("poster.md").unwrap(),
                to: agent("mia", "m3"),
                title: Some("design the poster".into()),
                for_whom: person("yuki"),
                asked: true,
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
    assert_eq!(made.act.wakes(), Wakes::Nobody);
    let row = t.row(&made.id).unwrap().unwrap();
    assert_eq!(row.state, State::Asked);
    assert!(!row.state.is_terminal());
    for act in ["claim", "close", "decline", "fail", "reassign"] {
        assert!(authorize(&row, &agent("mia", "m3"), act).is_err(), "{act}");
    }
    assert!(authorize(&row, &agent("yuki", "j1"), "cancel").is_ok());
    let allowed = t
        .append(
            &made.id,
            &conv,
            Some(Party::Human {
                human: HumanId("mia".into()),
            }),
            TaskAct::Allowed { note: None },
        )
        .unwrap();
    assert_eq!(allowed.act.wakes(), Wakes::Addressee);
    assert_eq!(t.row(&made.id).unwrap().unwrap().state, State::Open);
}

#[test]
fn a_row_is_for_someone_else_only_when_not_the_doers_person() {
    let for_mia = row(
        "family",
        agent("yuki", "j1"),
        agent("yuki", "j2"),
        person("mia"),
    );
    assert_eq!(for_mia.for_someone_else(), Some(&HumanId("mia".into())));
    let own = row(
        "family",
        agent("yuki", "j1"),
        agent("yuki", "j2"),
        person("yuki"),
    );
    assert_eq!(own.for_someone_else(), None);
    let before = row("family", agent("yuki", "j1"), agent("yuki", "j2"), None);
    assert_eq!(before.for_someone_else(), None);
}
