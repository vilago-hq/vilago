use super::*;
use crate::ids::{ConvId, InstanceKey};
use crate::zones::Wall;
use chrono::NaiveDate;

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
fn day(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, DAY_FORMAT).unwrap()
}
fn due16() -> DueDate {
    DueDate::new("2026-10-16", Some("15:00"), "America/Los_Angeles").unwrap()
}
/// A row j1 raised for `to` in `room`, by `verb`, due as `due` says.
fn raised(t: &Tasks, verb: Verb, to: Party, due: Option<DueDate>) -> Row {
    let made = t
        .create_checked(
            NewRow {
                conv: ConvId("room".into()),
                by: Some(j1()),
                verb,
                pointer: Pointer::new("call").unwrap(),
                to,
                title: Some("call the bank".into()),
                due,
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
    t.row_raw(&made.id).unwrap().unwrap()
}
/// `a` on `r` by `by`, and the row after it.
fn act(t: &Tasks, r: &Row, by: Party, a: TaskAct) -> Row {
    t.append(&r.id, &r.origin, Some(by), a).unwrap();
    t.row_raw(&r.id).unwrap().unwrap()
}

#[test]
fn a_due_is_a_real_day_time_and_zone() {
    let d = DueDate::new("2026-10-16", Some("15:00"), "America/Los_Angeles").unwrap();
    assert_eq!(
        (d.day.as_str(), d.at.as_deref(), d.zone.as_str()),
        ("2026-10-16", Some("15:00"), "America/Los_Angeles")
    );
    assert!(DueDate::new("2026-10-16", None, "UTC").is_ok());
    for (day, at, zone) in [
        ("2026-02-30", None, "UTC"),
        ("16/10/2026", None, "UTC"),
        ("2026-10-6", None, "UTC"),
        ("2026-10-16", Some("25:00"), "UTC"),
        ("2026-10-16", Some("3pm"), "UTC"),
        ("2026-10-16", Some("9:00"), "UTC"),
        ("2026-10-16", None, "Mars/Olympus"),
        ("2026-10-16", None, "PST"),
    ] {
        assert!(
            DueDate::new(day, at, zone).is_err(),
            "{day} {at:?} {zone} is refused"
        );
    }
}

#[test]
fn a_rows_due_and_later_fold_and_leave_its_state() {
    let t = Tasks::open(&scratch("due-fold")).unwrap();
    let r = raised(&t, Verb::Do, yuki(), Some(due16()));
    assert_eq!((r.due.clone(), r.later.clone()), (Some(due16()), None));
    let r = act(&t, &r, yuki(), TaskAct::Claimed);
    let r = act(
        &t,
        &r,
        yuki(),
        TaskAct::PutOff {
            step: 1,
            until: Some("2026-10-14".into()),
        },
    );
    assert_eq!(r.state, State::Claimed, "put off, still claimed");
    assert_eq!(
        r.later,
        Some(Later {
            step: 1,
            until: Some("2026-10-14".into())
        })
    );
    assert_eq!(r.due, Some(due16()), "Later never moves the due date");
    let r = act(&t, &r, yuki(), TaskAct::BroughtBack);
    assert_eq!((r.state, r.later.clone()), (State::Claimed, None));
    let r = act(
        &t,
        &r,
        yuki(),
        TaskAct::PutOff {
            step: 4,
            until: None,
        },
    );
    let r = act(&t, &r, yuki(), when(None));
    assert_eq!(
        (r.due.clone(), r.later.clone()),
        (None, None),
        "no date, and back"
    );
    let r = act(
        &t,
        &r,
        yuki(),
        TaskAct::PutOff {
            step: 1,
            until: None,
        },
    );
    let r = act(&t, &r, yuki(), when(Some(due16())));
    assert_eq!((r.due.clone(), r.later.clone()), (Some(due16()), None));
    assert_eq!(r.state, State::Claimed);
}

#[test]
fn later_carries_on_and_resets() {
    let t = Tasks::open(&scratch("due-steps")).unwrap();
    let today = day("2026-10-13");
    let step = |a: &TaskAct| match a {
        TaskAct::PutOff { step, .. } => *step,
        other => panic!("{other:?}"),
    };
    let mut r = raised(&t, Verb::Do, yuki(), None);
    let mut steps = Vec::new();
    for _ in 0..5 {
        let a = put_off(&r, today);
        steps.push(step(&a));
        r = act(&t, &r, yuki(), a);
    }
    assert_eq!(steps, [1, 2, 3, 4, 4], "carries on, at most Someday");
    r = act(&t, &r, yuki(), TaskAct::BroughtBack);
    assert_eq!(step(&put_off(&r, today)), 1, "Now resets it");
    r = act(&t, &r, yuki(), put_off(&r, today));
    r = act(&t, &r, yuki(), put_off(&r, today));
    assert_eq!(r.later.as_ref().map(|l| l.step), Some(2));
    r = act(&t, &r, yuki(), when(Some(due16())));
    assert_eq!(step(&put_off(&r, today)), 1, "a date resets it");
}

/// Review Focus 3: each step's day, across a month and a year end.
#[test]
fn put_off_days_cross_month_and_year_ends() {
    let t = Tasks::open(&scratch("due-days")).unwrap();
    let until = |before: u8, on: &str| -> Option<String> {
        let mut r = raised(&t, Verb::Do, yuki(), None);
        if before > 0 {
            r = act(
                &t,
                &r,
                yuki(),
                TaskAct::PutOff {
                    step: before,
                    until: None,
                },
            );
        }
        match put_off(&r, day(on)) {
            TaskAct::PutOff { until, .. } => until,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(until(0, "2026-12-31").as_deref(), Some("2027-01-01"));
    // A Sunday gives the next day; a Monday, the Monday after.
    assert_eq!(until(1, "2026-12-27").as_deref(), Some("2026-12-28"));
    assert_eq!(until(1, "2026-12-28").as_deref(), Some("2027-01-04"));
    assert_eq!(until(2, "2026-12-31").as_deref(), Some("2027-01-01"));
    assert_eq!(until(2, "2027-01-15").as_deref(), Some("2027-02-01"));
    assert_eq!(until(3, "2027-01-15"), None, "Someday");
}

#[test]
fn when_later_and_now_are_the_persons_own() {
    let t = Tasks::open(&scratch("due-who")).unwrap();
    let task = raised(&t, Verb::Do, yuki(), None);
    let decision = raised(&t, Verb::Decide, yuki(), None);
    for r in [&task, &decision] {
        for a in ["when", "later"] {
            assert!(authorize(r, &yuki(), a).is_ok(), "{a} on {:?}", r.kind);
            assert!(authorize(r, &j1(), a).is_err(), "not j1's to {a}");
        }
        assert!(authorize(r, &yuki(), "now").is_err(), "not put off");
    }
    let off = act(
        &t,
        &task,
        yuki(),
        TaskAct::PutOff {
            step: 1,
            until: None,
        },
    );
    assert!(authorize(&off, &yuki(), "now").is_ok());
    assert!(authorize(&off, &j1(), "now").is_err());
    let over = act(
        &t,
        &off,
        yuki(),
        TaskAct::Closed {
            note: None,
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        },
    );
    for a in ["when", "later", "now"] {
        assert!(authorize(&over, &yuki(), a).is_err(), "{a} once it ended");
    }
    let agents = raised(&t, Verb::Do, j1(), None);
    for a in ["when", "later", "now"] {
        assert!(authorize(&agents, &j1(), a).is_err(), "{a} on agent work");
        assert!(authorize(&agents, &yuki(), a).is_err(), "{a} on agent work");
    }
    let mut approval = task.clone();
    approval.approval = Some("installs:1".into());
    assert!(authorize(&approval, &yuki(), "later").is_err());
}

#[test]
fn the_three_acts_wake_nobody_and_say_nothing() {
    for a in [
        when(Some(due16())),
        when(None),
        TaskAct::PutOff {
            step: 1,
            until: Some("2026-10-14".into()),
        },
        TaskAct::BroughtBack,
    ] {
        assert_eq!(a.wakes(), Wakes::Nobody, "{a:?}");
        assert_eq!(a.said(), "", "{a:?}");
        assert_eq!(a.note(), None, "{a:?}");
        assert_eq!(a.state(), None, "{a:?} leaves the state");
    }
    assert_eq!(TaskAct::Claimed.state(), Some(State::Claimed));
    assert_eq!(
        act_from("now", None, None, Vec::new()),
        Ok(TaskAct::BroughtBack)
    );
    assert!(act_from("later", None, None, Vec::new()).is_err());
}

#[test]
fn a_due_is_absent_unless_set() {
    let created = |due: Option<DueDate>| TaskAct::Created {
        verb: Verb::Do,
        pointer: Pointer::new("call").unwrap(),
        to: yuki(),
        note: None,
        after: Vec::new(),
        title: None,
        for_whom: None,
        asked: false,
        opens: None,
        approval: None,
        follows: Vec::new(),
        within: None,
        choices: None,
        due,
        notes: None,
        repeat: None,
        repeats: None,
        parent: None,
        titled_by: None,
        raised_from: None,
        from_their_words: false,
        tags: Vec::new(),
    };
    let plain = serde_json::to_value(created(None)).unwrap();
    assert!(plain.get("due").is_none(), "{plain}");
    let dated = serde_json::to_value(created(Some(due16()))).unwrap();
    assert_eq!(
        dated["due"],
        serde_json::json!({"day": "2026-10-16", "at": "15:00", "zone": "America/Los_Angeles"})
    );
    for (a, json) in [
        (
            TaskAct::PutOff {
                step: 2,
                until: Some("2026-10-19".into()),
            },
            serde_json::json!({"act": "put_off", "step": 2, "until": "2026-10-19"}),
        ),
        (
            TaskAct::PutOff {
                step: 4,
                until: None,
            },
            serde_json::json!({"act": "put_off", "step": 4}),
        ),
        (
            TaskAct::BroughtBack,
            serde_json::json!({"act": "brought_back"}),
        ),
        (
            when(None),
            serde_json::json!({"act": "edited", "due": {"change": "clear"}}),
        ),
        (
            when(Some(DueDate::new("2026-10-16", None, "UTC").unwrap())),
            serde_json::json!({"act": "edited", "due": {"change": "set",
                    "to": {"day": "2026-10-16", "zone": "UTC"}}}),
        ),
    ] {
        assert_eq!(serde_json::to_value(&a).unwrap(), json);
        assert_eq!(serde_json::from_value::<TaskAct>(json).unwrap(), a);
    }
}

#[test]
fn wall_today_is_the_day_in_its_zone() {
    // 2026-10-14T03:00Z: still the 13th in Los Angeles.
    let at = 1_791_946_800;
    assert_eq!(
        Wall::Person(chrono_tz::America::Los_Angeles).today(at),
        day("2026-10-13")
    );
    assert_eq!(Wall::Person(chrono_tz::UTC).today(at), day("2026-10-14"));
}

/// Deploy's review of #1041 (3): **a person's item handed to an agent
/// drops its Later**, which no agent's row has and nothing could clear.
#[test]
fn a_reassigned_item_drops_its_later() {
    let t = Tasks::open(&scratch("due-reassign")).unwrap();
    let r = raised(&t, Verb::Do, yuki(), Some(due16()));
    let r = act(
        &t,
        &r,
        yuki(),
        TaskAct::PutOff {
            step: 4,
            until: None,
        },
    );
    let r = act(&t, &r, j1(), TaskAct::reassigned(j1()));
    assert_eq!((r.kind, r.later.clone()), (RowKind::Agent, None));
    assert_eq!(r.due, Some(due16()), "its due goes with it");
}
