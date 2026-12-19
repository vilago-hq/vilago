use super::*;
use crate::ids::{ConvId, InstanceKey};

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
fn s1() -> Party {
    Party::Agent {
        instance: InstanceKey::new("sam", "s1"),
    }
}
fn choose(any: bool) -> Option<Choices> {
    Some(Choices {
        options: vec!["Thu 15".into(), "Fri 16".into()],
        any,
    })
}
/// A row j1 raised for Yuki in `room`, by `verb`.
fn raised(t: &Tasks, verb: Verb, choices: Option<Choices>) -> Row {
    let made = t
        .create_checked(
            NewRow {
                conv: ConvId("room".into()),
                by: Some(j1()),
                verb,
                pointer: Pointer::new("call").unwrap(),
                to: yuki(),
                title: Some("which day for the call?".into()),
                choices,
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
    t.row_raw(&made.id).unwrap().unwrap()
}

/// **Deploy's M1 on #1034: a row's kind follows its addressee.** A
/// person's task handed to an agent is that agent's work, which it may
/// not delete; an agent's row handed to a person is theirs, and theirs to
/// delete -- so the seat-only rule and Delete follow the current
/// addressee, not the first.
#[test]
fn a_rows_kind_follows_its_addressee_after_a_reassign() {
    let t = Tasks::open(&crate::test_support::scratch("kinds-reassign")).unwrap();
    let r = raised(&t, Verb::Do, None);
    t.append(
        &r.id,
        &r.origin,
        Some(j1()),
        TaskAct::Reassigned { to: s1() },
    )
    .unwrap();
    let r = t.row_raw(&r.id).unwrap().unwrap();
    assert_eq!(r.kind, RowKind::Agent);
    assert!(
        authorize(&r, &s1(), "delete").is_err(),
        "an agent may not delete"
    );
    let mine = t
        .create(NewRow {
            conv: ConvId("room".into()),
            by: Some(j1()),
            verb: Verb::Decide,
            pointer: Pointer::new("x").unwrap(),
            to: s1(),
            ..Default::default()
        })
        .unwrap();
    t.append(
        &mine.id,
        &mine.conv,
        Some(j1()),
        TaskAct::Reassigned { to: yuki() },
    )
    .unwrap();
    let r = t.row_raw(&mine.id).unwrap().unwrap();
    assert_eq!(r.kind, RowKind::Decision);
    authorize(&r, &yuki(), "delete").unwrap();
}

/// **Deploy's M3 on #1034: an answer carries no files.** It is the
/// person's words; files an agent attached would be credited to them.
#[test]
fn an_answer_carries_no_files() {
    assert!(act_from(
        "answer",
        Some("Fri 16".into()),
        None,
        vec!["plan.md".into()]
    )
    .is_err());
    assert!(act_from("answer", Some("Fri 16".into()), None, Vec::new()).is_ok());
}

/// **A row's kind, from who it is for and what it asks** (#1022).
#[test]
fn a_rows_kind_is_who_it_is_for_and_what_it_asks() {
    assert_eq!(RowKind::of(Verb::Do, &j1()), RowKind::Agent);
    assert_eq!(RowKind::of(Verb::Decide, &j1()), RowKind::Agent);
    assert_eq!(RowKind::of(Verb::Do, &yuki()), RowKind::Task);
    assert_eq!(RowKind::of(Verb::Review, &yuki()), RowKind::Task);
    assert_eq!(RowKind::of(Verb::Decide, &yuki()), RowKind::Decision);
    assert_eq!(RowKind::of(Verb::Answer, &yuki()), RowKind::Decision);
}

/// **Options: two to six, one line each, none blank or repeated.**
#[test]
fn options_are_two_to_six_lines() {
    assert!(choose(false).unwrap().check().is_ok());
    let one = Choices {
        options: vec!["Thu".into()],
        any: false,
    };
    assert!(one.check().is_err());
    let seven = Choices {
        options: (1..=7).map(|n| n.to_string()).collect(),
        any: false,
    };
    assert!(seven.check().is_err());
    let twice = Choices {
        options: vec!["Thu".into(), "Thu".into()],
        any: false,
    };
    assert!(twice.check().is_err());
    let lines = Choices {
        options: vec!["a\nb".into(), "c".into()],
        any: false,
    };
    assert!(lines.check().is_err());
    // **An option stays a chip's length**, whatever a title's: 60.
    let long = Choices {
        options: vec!["x".repeat(61), "c".into()],
        any: false,
    };
    assert!(long.check().is_err());
    let sixty = Choices {
        options: vec!["x".repeat(60), "c".into()],
        any: false,
    };
    assert!(sixty.check().is_ok());
}

/// **A decision carries its options, and its answer is its decided
/// close's note.**
#[test]
fn a_decision_carries_its_options_and_its_answer_is_the_note() {
    let t = Tasks::open(&crate::test_support::scratch("kinds-answer")).unwrap();
    let r = raised(&t, Verb::Decide, choose(true));
    assert_eq!(r.kind, RowKind::Decision);
    assert_eq!(r.choices, choose(true));
    authorize(&r, &yuki(), "decide").unwrap();
    let act = act_from("decide", Some("Thu 15, Fri 16".into()), None, Vec::new()).unwrap();
    t.append(&r.id, &r.origin, Some(yuki()), act).unwrap();
    let r = t.row_raw(&r.id).unwrap().unwrap();
    assert_eq!(r.state, State::Closed);
    assert_eq!(
        r.notes.last().map(|n| (n.act, n.text.as_str())),
        Some(("decided", "Thu 15, Fri 16"))
    );
}

/// **Review Focus 4: Delete is its person's, tells its asker, and
/// Restore brings it back.**
#[test]
fn a_deleted_item_tells_its_asker_and_restores() {
    let t = Tasks::open(&crate::test_support::scratch("kinds-delete")).unwrap();
    let r = raised(&t, Verb::Do, None);
    assert_eq!(r.kind, RowKind::Task);
    assert!(authorize(&r, &j1(), "delete").is_err(), "the asker may not");
    authorize(&r, &yuki(), "delete").unwrap();
    let act = act_from("delete", None, None, Vec::new()).unwrap();
    assert_eq!(act.wakes(), Wakes::Poster, "its asker is told");
    t.append(&r.id, &r.origin, Some(yuki()), act).unwrap();
    let r = t.row_raw(&r.id).unwrap().unwrap();
    assert_eq!((r.state, r.dropped), (State::Declined, true));
    assert!(authorize(&r, &j1(), "restore").is_err());
    authorize(&r, &yuki(), "restore").unwrap();
    t.append(
        &r.id,
        &r.origin,
        Some(yuki()),
        act_from("restore", None, None, Vec::new()).unwrap(),
    )
    .unwrap();
    let r = t.row_raw(&r.id).unwrap().unwrap();
    assert_eq!((r.state, r.dropped), (State::Open, false));
    // An agent's own row is not a person's to delete.
    let mine = t
        .create(NewRow {
            conv: ConvId("room".into()),
            by: Some(j1()),
            verb: Verb::Do,
            pointer: Pointer::new("x").unwrap(),
            to: j1(),
            ..Default::default()
        })
        .unwrap();
    let mine = t.row_raw(&mine.id).unwrap().unwrap();
    assert!(authorize(&mine, &j1(), "delete").is_err());
}

/// **Review Focus 3 (the model's half): an answer is recorded by the
/// person's own agent only, on their decision.**
#[test]
fn only_its_persons_own_agent_records_an_answer() {
    let t = Tasks::open(&crate::test_support::scratch("kinds-answer-by")).unwrap();
    let d = raised(&t, Verb::Answer, None);
    authorize(&d, &j1(), "answer").unwrap();
    assert!(
        authorize(&d, &s1(), "answer").is_err(),
        "another person's agent"
    );
    assert!(
        authorize(&d, &yuki(), "answer").is_err(),
        "a person decides, not answers"
    );
    let task = raised(&t, Verb::Do, None);
    assert!(
        authorize(&task, &j1(), "answer").is_err(),
        "a task is done, not answered"
    );
    assert!(
        act_from("answer", None, None, Vec::new()).is_err(),
        "an answer says something"
    );
    assert!(matches!(
        act_from("answer", Some("Riverside".into()), None, Vec::new()).unwrap(),
        TaskAct::Closed { decided: true, .. }
    ));
}

/// **Review Focus 5: the new fields are absent from what is written
/// unless used**, so a row written today reads the same to an older build.
#[test]
fn the_new_fields_are_absent_unless_used() {
    let d = TaskAct::Declined {
        note: None,
        files: Vec::new(),
        dropped: false,
    };
    assert!(!serde_json::to_string(&d).unwrap().contains("dropped"));
    let c: TaskAct = serde_json::from_str(
            r#"{"act":"created","verb":"decide","pointer":"p","to":{"party":"human","human":"yuki"},"note":null}"#,
        )
        .unwrap();
    assert!(!serde_json::to_string(&c).unwrap().contains("choices"));
    let old: TaskAct = serde_json::from_str(r#"{"act":"declined","note":"no"}"#).unwrap();
    assert!(matches!(old, TaskAct::Declined { dropped: false, .. }));
}
