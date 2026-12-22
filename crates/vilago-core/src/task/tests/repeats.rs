use super::*;
use crate::ids::{ConvId, InstanceKey};
use Weekday::{Fri, Mon, Sat, Sun, Tue, Wed};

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
fn due(day: &str) -> DueDate {
    DueDate::new(day, Some("15:00"), "America/Los_Angeles").unwrap()
}
fn rep(rule: Rule) -> Repeat {
    Repeat { rule, until: None }
}
fn weekly(every: u16, days: &[Weekday]) -> Rule {
    Rule::Weekly {
        every,
        days: days.to_vec(),
    }
}
fn each(every: u16, days: &[u8]) -> Rule {
    Rule::Monthly {
        every,
        on: MonthlyOn::Each(days.to_vec()),
    }
}
fn the(every: u16, nth: Nth, what: OnWhat) -> Rule {
    Rule::Monthly {
        every,
        on: MonthlyOn::The { nth, what },
    }
}
/// The next `n` days `rule` gives after `from`.
fn after(rule: Rule, from: &str, n: usize) -> Vec<String> {
    let r = rep(rule);
    let mut d = due(from);
    let mut out = Vec::new();
    for _ in 0..n {
        d = r.next_after(&d).expect("a next one");
        out.push(d.day.clone());
    }
    out
}
fn raised_with(t: &Tasks, repeat: Option<Repeat>, notes: Option<&str>) -> Row {
    let made = t
        .create_checked(
            NewRow {
                conv: ConvId("room".into()),
                by: Some(j1()),
                verb: Verb::Do,
                pointer: Pointer::new("bins").unwrap(),
                to: yuki(),
                title: Some("take out the recycling".into()),
                due: Some(due("2026-10-13")),
                repeat,
                notes: notes.map(str::to_string),
                repeats: Some(TaskId("t9".into())),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
    t.row_raw(&made.id).unwrap().unwrap()
}
fn act(t: &Tasks, r: &Row, a: TaskAct) -> Row {
    t.append(&r.id, &r.origin, Some(yuki()), a).unwrap();
    t.row_raw(&r.id).unwrap().unwrap()
}

/// Mockup 2e's lines, and the LLD's.
#[test]
fn each_rule_says_itself() {
    let said = |rule: Rule| rep(rule).said();
    assert_eq!(said(Rule::Daily { every: 1 }), "Every day");
    assert_eq!(said(Rule::Daily { every: 3 }), "Every 3 days");
    assert_eq!(said(weekly(1, &[Tue])), "Every week on Tuesday");
    assert_eq!(
        said(weekly(2, &[Fri, Mon, Wed])),
        "Every 2 weeks on Mon, Wed and Fri"
    );
    assert_eq!(said(weekly(1, &[Sun, Sat])), "Every week on Sat and Sun");
    assert_eq!(said(each(1, &[15, 1])), "Monthly on the 1st and 15th");
    assert_eq!(said(each(2, &[22])), "Every 2 months on the 22nd");
    assert_eq!(
        said(each(1, &[1, 2, 3, 4, 11, 12, 13, 21, 22, 23, 31])),
        "Monthly on the 1st, 2nd, 3rd, 4th, 11th, 12th, 13th, 21st, 22nd, 23rd and 31st"
    );
    assert_eq!(
        said(the(1, Nth::Second, OnWhat::Day(Tue))),
        "Every month on the second Tuesday"
    );
    assert_eq!(
        said(the(1, Nth::Last, OnWhat::Weekday)),
        "Every month on the last weekday"
    );
    assert_eq!(
        said(the(1, Nth::First, OnWhat::AnyDay)),
        "Every month on the first day"
    );
    assert_eq!(
        said(the(3, Nth::Last, OnWhat::WeekendDay)),
        "Every 3 months on the last weekend day"
    );
    let until = Repeat {
        rule: weekly(1, &[Tue]),
        until: Some("2027-06-30".into()),
    };
    assert_eq!(until.said(), "Every week on Tuesday, until 30 Jun 2027");
}

#[test]
fn next_dates_by_rule() {
    assert_eq!(
        after(Rule::Daily { every: 3 }, "2026-10-13", 2),
        ["2026-10-16", "2026-10-19"]
    );
    assert_eq!(
        after(weekly(1, &[Tue]), "2026-10-13", 2),
        ["2026-10-20", "2026-10-27"]
    );
    assert_eq!(
        after(weekly(2, &[Mon, Wed, Fri]), "2026-10-12", 4),
        ["2026-10-14", "2026-10-16", "2026-10-26", "2026-10-28"]
    );
    assert_eq!(
        after(weekly(1, &[Sat, Sun]), "2026-10-11", 2),
        ["2026-10-17", "2026-10-18"]
    );
    // Weeks start on Monday (Yuki): Sat and Sun are one week's.
    assert_eq!(
        after(weekly(2, &[Sat, Sun]), "2026-10-17", 2),
        ["2026-10-18", "2026-10-31"]
    );
    assert_eq!(
        after(each(1, &[1, 15]), "2026-10-01", 3),
        ["2026-10-15", "2026-11-01", "2026-11-15"]
    );
    let next = rep(Rule::Daily { every: 1 })
        .next_after(&due("2026-10-13"))
        .unwrap();
    assert_eq!(
        (next.at.as_deref(), next.zone.as_str()),
        (Some("15:00"), "America/Los_Angeles"),
        "its time and zone are kept"
    );
}

/// Review Focus 1.
#[test]
fn next_dates_cross_month_ends_and_leap_years() {
    assert_eq!(
        after(each(1, &[31]), "2027-03-31", 2),
        ["2027-04-30", "2027-05-31"]
    );
    assert_eq!(after(each(1, &[29]), "2027-01-29", 1), ["2027-02-28"]);
    assert_eq!(after(each(1, &[29]), "2028-01-29", 1), ["2028-02-29"]);
    assert_eq!(
        after(each(1, &[30, 31]), "2027-04-29", 2),
        ["2027-04-30", "2027-05-30"],
        "one date where two clamp to it"
    );
    assert_eq!(
        after(Rule::Daily { every: 1 }, "2028-02-28", 2),
        ["2028-02-29", "2028-03-01"]
    );
    assert_eq!(after(each(1, &[31]), "2026-12-31", 1), ["2027-01-31"]);
}

/// Review Focus 2.
#[test]
fn the_nth_day_rules() {
    assert_eq!(
        after(the(1, Nth::Second, OnWhat::Day(Tue)), "2026-10-13", 2),
        ["2026-11-10", "2026-12-08"]
    );
    assert_eq!(
        after(the(2, Nth::Second, OnWhat::Day(Tue)), "2026-10-13", 1),
        ["2026-12-08"]
    );
    assert_eq!(
        after(the(1, Nth::Last, OnWhat::Weekday), "2026-10-30", 1),
        ["2026-11-30"]
    );
    assert_eq!(
        after(the(1, Nth::First, OnWhat::AnyDay), "2026-10-01", 1),
        ["2026-11-01"]
    );
    assert_eq!(
        after(the(1, Nth::Last, OnWhat::WeekendDay), "2026-10-31", 1),
        ["2026-11-29"]
    );
    assert_eq!(
        after(the(1, Nth::First, OnWhat::Day(Mon)), "2026-10-01", 1),
        ["2026-10-05"],
        "in the same month, after the due"
    );
    assert_eq!(
        after(the(1, Nth::Fourth, OnWhat::Weekday), "2026-10-31", 1),
        ["2026-11-05"]
    );
}

#[test]
fn until_ends_the_series() {
    let r = Repeat {
        rule: Rule::Daily { every: 1 },
        until: Some("2026-10-14".into()),
    };
    assert_eq!(
        r.next_after(&due("2026-10-13")).map(|d| d.day),
        Some("2026-10-14".into())
    );
    assert_eq!(r.next_after(&due("2026-10-14")), None);
}

#[test]
fn a_rule_is_checked_when_set() {
    let d = due("2026-10-13");
    let bad = [
        rep(Rule::Daily { every: 0 }),
        rep(Rule::Daily { every: 100 }),
        rep(weekly(1, &[])),
        rep(weekly(1, &[Mon, Mon])),
        rep(each(1, &[])),
        rep(each(1, &[0])),
        rep(each(1, &[32])),
        rep(each(1, &[5, 5])),
        Repeat {
            rule: Rule::Daily { every: 1 },
            until: Some("2026-10-12".into()),
        },
        Repeat {
            rule: Rule::Daily { every: 1 },
            until: Some("someday".into()),
        },
    ];
    for r in &bad {
        assert!(r.check(Some(&d)).is_err(), "{r:?}");
    }
    assert!(rep(Rule::Daily { every: 1 })
        .check(None)
        .unwrap_err()
        .contains("due date"));
    assert!(rep(weekly(2, &[Mon, Fri])).check(Some(&d)).is_ok());
    assert!(Repeat {
        rule: each(1, &[31]),
        until: Some("2026-10-13".into()),
    }
    .check(Some(&d))
    .is_ok());
}

#[test]
fn repeat_and_notes_fold() {
    let t = Tasks::open(&scratch("rep-fold")).unwrap();
    let tuesdays = rep(weekly(1, &[Tue]));
    let r = raised_with(&t, Some(tuesdays.clone()), Some("blue bin"));
    assert_eq!(
        (
            r.repeat.clone(),
            r.person_notes.as_deref(),
            r.repeats.clone()
        ),
        (
            Some(tuesdays.clone()),
            Some("blue bin"),
            Some(TaskId("t9".into()))
        )
    );
    let r = act(
        &t,
        &r,
        TaskAct::PutOff {
            step: 1,
            until: Some("2026-10-14".into()),
        },
    );
    let r = act(
        &t,
        &r,
        TaskAct::Edited {
            due: None,
            repeat: None,
            notes: Some(Change::Set {
                to: "green bin".into(),
            }),
            title: None,
        },
    );
    assert_eq!(r.person_notes.as_deref(), Some("green bin"));
    assert!(r.later.is_some(), "notes leave Later");
    let r = act(
        &t,
        &r,
        TaskAct::Edited {
            due: None,
            repeat: Some(Change::Clear),
            notes: None,
            title: None,
        },
    );
    assert_eq!(
        (r.repeat.clone(), r.due.clone()),
        (None, Some(due("2026-10-13")))
    );
    assert!(r.later.is_some(), "a repeat leaves Later");
    let r = act(&t, &r, when(Some(due("2026-10-20"))));
    assert_eq!(r.later, None, "a date still brings it back");
    assert_eq!(r.person_notes.as_deref(), Some("green bin"));
}

#[test]
fn notes_are_the_persons_own() {
    let t = Tasks::open(&scratch("rep-notes")).unwrap();
    let r = raised_with(&t, None, None);
    assert!(authorize(&r, &yuki(), "notes").is_ok());
    assert!(authorize(&r, &j1(), "notes").is_err());
    let over = act(
        &t,
        &r,
        TaskAct::Closed {
            note: None,
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        },
    );
    assert!(authorize(&over, &yuki(), "notes").is_err());
    assert_eq!(NOTES_MAX, 2000);
    assert!(check_notes(&"é".repeat(NOTES_MAX)).is_ok());
    assert!(check_notes(&"é".repeat(NOTES_MAX + 1)).is_err());
    assert!(act_from("notes", None, None, Vec::new()).is_err());
}

#[test]
fn a_repeat_is_absent_unless_set() {
    for (r, json) in [
        (
            Repeat {
                rule: weekly(2, &[Mon, Wed, Fri]),
                until: Some("2027-06-30".into()),
            },
            serde_json::json!({"rule": {"type": "weekly", "every": 2,
                    "days": ["mon", "wed", "fri"]}, "until": "2027-06-30"}),
        ),
        (
            rep(each(1, &[1, 15])),
            serde_json::json!({"rule": {"type": "monthly", "every": 1, "on": {"each": [1, 15]}}}),
        ),
        (
            rep(the(1, Nth::Second, OnWhat::Day(Tue))),
            serde_json::json!({"rule": {"type": "monthly", "every": 1,
                    "on": {"the": {"nth": "second", "what": {"day": "tue"}}}}}),
        ),
        (
            rep(the(1, Nth::Last, OnWhat::Weekday)),
            serde_json::json!({"rule": {"type": "monthly", "every": 1,
                    "on": {"the": {"nth": "last", "what": "weekday"}}}}),
        ),
        (
            rep(Rule::Daily { every: 3 }),
            serde_json::json!({"rule": {"type": "daily", "every": 3}}),
        ),
    ] {
        assert_eq!(serde_json::to_value(&r).unwrap(), json);
        assert_eq!(serde_json::from_value::<Repeat>(json).unwrap(), r);
    }
    let v = serde_json::to_value(when(None)).unwrap();
    assert!(v.get("repeat").is_none() && v.get("notes").is_none(), "{v}");
    let created = serde_json::to_value(TaskAct::Created {
        verb: Verb::Do,
        pointer: Pointer::new("bins").unwrap(),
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
        due: None,
        repeat: None,
        notes: None,
        repeats: None,
        parent: None,
        titled_by: None,
        raised_from: None,
        from_their_words: false,
        tags: Vec::new(),
    })
    .unwrap();
    for k in ["repeat", "notes", "repeats"] {
        assert!(created.get(k).is_none(), "{created}");
    }
}

/// **Handing on keeps the task's values** (#1072, LLD proposed 13): its
/// day, time and repeat. Only the holder's own Later and old private
/// notes go (PR 5's final review, I1, which dropped the repeat too).
#[test]
fn a_hand_on_keeps_the_repeat_and_drops_the_holders_own() {
    let t = Tasks::open(&scratch("rep-reassign")).unwrap();
    let r = raised_with(&t, Some(rep(weekly(1, &[Tue]))), Some("blue bin"));
    let r = act(
        &t,
        &r,
        TaskAct::PutOff {
            step: 1,
            until: None,
        },
    );
    assert!(r.later.is_some());
    let mia = Party::Human {
        human: HumanId("mia".into()),
    };
    let r = act(&t, &r, TaskAct::reassigned(mia));
    assert_eq!(
        r.repeat,
        Some(rep(weekly(1, &[Tue]))),
        "the repeat is the task's"
    );
    assert_eq!(r.due, Some(due("2026-10-13")), "and so is its day");
    assert_eq!(
        (r.later.clone(), r.person_notes.clone()),
        (None, None),
        "the holder's own go"
    );
}
