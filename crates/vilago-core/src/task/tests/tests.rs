use super::*;
use crate::ids::InstanceKey;

/// **A visitor's row reads as a stranger's on an older build** (#971 PR
/// 4b). 5732b84's `Stranger` has no fields: a line it could not read
/// would be skipped, and with its `created` line the whole row would be
/// gone. A stranger's row without a visitor is written as it always was.
#[test]
fn a_visitors_row_reads_as_a_strangers_on_an_older_build() {
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum Before {
        Person { human: HumanId },
        Stranger,
        System,
    }
    let ann = ForWhom::Stranger {
        visitor: Some(AskedBy {
            key: "AAAA1111".into(),
            name: "Ann".into(),
        }),
    };
    let line = serde_json::to_string(&ann).unwrap();
    assert_eq!(
        serde_json::from_str::<Before>(&line).unwrap(),
        Before::Stranger,
        "{line}"
    );
    assert_eq!(serde_json::from_str::<ForWhom>(&line).unwrap(), ann);
    let anyone = ForWhom::Stranger { visitor: None };
    assert_eq!(
        serde_json::to_string(&anyone).unwrap(),
        r#"{"kind":"stranger"}"#
    );
    assert_eq!(
        serde_json::from_str::<ForWhom>(r#"{"kind":"stranger"}"#).unwrap(),
        anyone
    );
    assert_eq!(ann_shown(&ann), "Ann (visitor)");
}

fn ann_shown(w: &ForWhom) -> String {
    match w {
        ForWhom::Stranger { visitor: Some(v) } => v.shown(),
        _ => String::new(),
    }
}

fn j2() -> Party {
    Party::Agent {
        instance: InstanceKey::new("yuki", "j2"),
    }
}
fn j1() -> Party {
    Party::Agent {
        instance: InstanceKey::new("yuki", "j1"),
    }
}
fn yuki() -> Party {
    Party::Human {
        human: HumanId("yuki".into()),
    }
}

fn created(to: Party) -> TaskAct {
    TaskAct::Created {
        follows: Vec::new(),
        within: None,
        approval: None,
        title: None,
        verb: Verb::Review,
        pointer: Pointer::new("https://example/issue/42").unwrap(),
        to,
        note: Some("before Friday".into()),
        after: Vec::new(),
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
        from_their_words: false,
        tags: Vec::new(),
    }
}

#[test]
fn prose_cannot_be_the_subject_of_a_task() {
    // A row whose subject is a paragraph is a row nobody can finish.
    assert!(Pointer::new("   ").is_none());
    assert!(Pointer::new("").is_none());
    assert!(Pointer::new(" docs/spec.md ").is_some());
}

/// **Two pointers on the same work** (#1798): t7719 was on an issue and
/// t7752, its continuation, on the same issue with a `#fragment`. A web
/// address is the same work without its fragment; a `#` in a room file or
/// in words is part of the name.
#[test]
fn a_web_address_is_the_same_work_without_its_fragment() {
    let work = |s: &str| Pointer::new(s).unwrap().work().to_string();
    let issue = "https://github.com/o/r/issues/1737";
    assert_eq!(work(issue), issue);
    assert_eq!(work(&format!("{issue}#step-2-continued")), issue);
    assert_eq!(work(&format!("{issue}#")), issue);
    assert_eq!(work("HTTP://x.org/a#b"), "HTTP://x.org/a");
    // A query is another page.
    assert_eq!(work("https://x.org/s?q=a#top"), "https://x.org/s?q=a");
    // Not a web address: the `#` is the name's.
    assert_eq!(work("#1798"), "#1798");
    assert_eq!(work("PR #12"), "PR #12");
    assert_eq!(work("docs/notes.md#later"), "docs/notes.md#later");
    assert_eq!(work("wt/j9-prompts"), "wt/j9-prompts");
}

/// **But a fragment that is a route is the page** (j2 on #1874): Gmail's
/// `#inbox/<id>` and an app's `#/x` or `#!/x` name the thing itself, so
/// two mails aren't one piece of work. Anchors still lose theirs:
/// GitHub's `#issuecomment-…` and `#L10-L20`, Docs' `#heading=…`.
#[test]
fn a_fragment_that_is_a_route_stays_part_of_the_work() {
    let work = |s: &str| Pointer::new(s).unwrap().work().to_string();
    for route in [
        "https://mail.google.com/mail/u/0/#inbox/FMfcgzQXJWDsKmtbXhTfnZb",
        "https://app.example.com/#/projects/12",
        "https://app.example.com/#!/projects/12",
        "https://app.example.com/#!projects",
    ] {
        assert_eq!(work(route), route);
    }
    assert_ne!(
        work("https://mail.google.com/mail/u/0/#inbox/FMfcgzA"),
        work("https://mail.google.com/mail/u/0/#inbox/FMfcgzB")
    );
    for (anchor, page) in [
        (
            "https://github.com/o/r/pull/1874#issuecomment-7076923495",
            "https://github.com/o/r/pull/1874",
        ),
        (
            "https://github.com/o/r/blob/main/a.rs#L10-L20",
            "https://github.com/o/r/blob/main/a.rs",
        ),
        (
            "https://docs.google.com/document/d/abc/edit#heading=h.x1",
            "https://docs.google.com/document/d/abc/edit",
        ),
    ] {
        assert_eq!(work(anchor), page);
    }
}

#[test]
fn completion_wakes_the_poster_and_claiming_wakes_nobody() {
    // The load-bearing property: completion is a state transition, never an
    // answerable message. Claiming is visible when looked at, and costs
    // nobody's attention now.
    assert_eq!(created(j2()).wakes(), Wakes::Addressee);
    assert_eq!(TaskAct::reassigned(j1()).wakes(), Wakes::Addressee);
    assert_eq!(
        TaskAct::Closed {
            decided: false,
            note: None,
            files: Vec::new(),
            links: Vec::new(),
        }
        .wakes(),
        Wakes::Poster
    );
    assert_eq!(
        TaskAct::Declined {
            note: None,
            files: Vec::new(),
            dropped: false,
        }
        .wakes(),
        Wakes::Poster
    );
    assert_eq!(
        TaskAct::Failed {
            note: None,
            files: Vec::new()
        }
        .wakes(),
        Wakes::Poster
    );
    assert_eq!(TaskAct::Claimed.wakes(), Wakes::Nobody);
    assert_eq!(TaskAct::cancelled(None).wakes(), Wakes::Nobody);
    assert_eq!(TaskAct::Reopened { note: None }.wakes(), Wakes::Nobody);
}

#[test]
fn declined_and_failed_are_not_the_same_answer() {
    // "Wrong person" and "right person, the world resisted" send whoever
    // asked to different places.
    assert_ne!(State::Declined, State::Failed);
    assert!(
        State::Declined.needs_somebody(),
        "wrong person: still needs one"
    );
    assert!(State::Failed.needs_somebody(), "resisted: still needs one");
    assert!(!State::Closed.needs_somebody());
    assert!(!State::Cancelled.needs_somebody(), "the poster withdrew it");
}

/// A transition, for the fold tests. `at` is deliberately unlike `seq`:
/// the two used to be interchangeable at the call site and one bug came of
/// exactly that.
fn at_seq(id: &str, seq: u64, at: u64, by: Party, act: TaskAct) -> Transition {
    Transition {
        id: TaskId(id.into()),
        seq,
        at,
        conv: crate::ids::ConvId("room".into()),
        by: Some(by),
        act,
    }
}

#[test]
fn a_row_is_the_fold_of_its_transitions() {
    let id = TaskId("t1".into());
    assert!(Row::fold([].iter(), &id).is_none(), "no Created, no row");

    let ts = [
        at_seq("t1", 1, 1_700_000_000, yuki(), created(j2())),
        at_seq("t1", 4, 1_700_000_500, j2(), TaskAct::Claimed),
        at_seq(
            "t1",
            9,
            1_700_009_999,
            j2(),
            TaskAct::Closed {
                decided: false,
                note: Some("looks right".into()),
                files: Vec::new(),
                links: Vec::new(),
            },
        ),
    ];
    let row = Row::fold(ts.iter(), &id).unwrap();
    assert_eq!(row.state, State::Closed);
    assert_eq!(row.poster, Some(yuki()));
    assert_eq!(row.addressee, j2());
    assert_eq!(row.ask_note.as_deref(), Some("before Friday"));
    assert_eq!(row.outcome_note.as_deref(), Some("looks right"));
    assert_eq!(row.last_moved, 9, "history ages by when it last MOVED");
    assert_eq!(
        row.moved_at, 1_700_009_999,
        "and the CLOCK is the clock, not the sequence number -- the board \
             renders this as an age, and handed a seq it read 1970"
    );
}

#[test]
fn reassignment_moves_the_addressee_and_reopens_the_row() {
    let id = TaskId("t2".into());
    let ts = [
        at_seq("t2", 1, 1_700_000_000, yuki(), created(j2())),
        at_seq("t2", 2, 1_700_000_100, yuki(), TaskAct::reassigned(j1())),
    ];
    let row = Row::fold(ts.iter(), &id).unwrap();
    assert_eq!(row.addressee, j1());
    assert_eq!(row.state, State::Open, "somebody else's now, and unclaimed");
}

#[test]
fn a_human_is_a_valid_addressee() {
    // Half the board is asking a person to decide something. Waking a human
    // drives no turn; their PA is woken to put it in front of them.
    let id = TaskId("t3".into());
    let ts = [at_seq(
        "t3",
        1,
        1_700_000_000,
        j2(),
        TaskAct::Created {
            follows: Vec::new(),
            within: None,
            approval: None,
            title: None,
            verb: Verb::Decide,
            pointer: Pointer::new("docs/adr/0005-draft.md").unwrap(),
            to: yuki(),
            note: Some("which option?".into()),
            after: Vec::new(),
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
            from_their_words: false,
            tags: Vec::new(),
        },
    )];
    let row = Row::fold(ts.iter(), &id).unwrap();
    assert_eq!(row.addressee, yuki());
    assert_eq!(row.verb, Verb::Decide);
}

#[test]
fn reopen_is_the_posters_recourse_and_wakes_nobody() {
    // Deliberate: reopening is a request for attention the poster then has
    // to make themselves, rather than a way to poke somebody repeatedly.
    let id = TaskId("t4".into());
    let ts = [
        at_seq("t4", 1, 1_700_000_000, yuki(), created(j2())),
        at_seq(
            "t4",
            2,
            1_700_000_100,
            j2(),
            TaskAct::Declined {
                note: Some("not mine".into()),
                files: Vec::new(),
                dropped: false,
            },
        ),
        at_seq(
            "t4",
            3,
            1_700_000_200,
            yuki(),
            TaskAct::Reopened { note: None },
        ),
    ];
    let row = Row::fold(ts.iter(), &id).unwrap();
    assert_eq!(row.state, State::Open);
    assert_eq!(TaskAct::Reopened { note: None }.wakes(), Wakes::Nobody);
}

#[test]
fn a_transition_before_the_row_exists_is_not_a_row() {
    // Ordering is the timeline's, not a caller's: a claim arriving first is
    // ignored rather than manufacturing a row with no pointer.
    let id = TaskId("t5".into());
    let ts = [at_seq("t5", 1, 1_700_000_000, j2(), TaskAct::Claimed)];
    assert!(Row::fold(ts.iter(), &id).is_none());
}

#[test]
fn every_act_has_a_state_and_a_wake() {
    // A new act added without thinking about either is the bug this pins.
    let acts = [
        created(j2()),
        TaskAct::Claimed,
        TaskAct::reassigned(j1()),
        TaskAct::Closed {
            decided: false,
            note: None,
            files: Vec::new(),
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
        TaskAct::Reopened { note: None },
    ];
    for a in &acts {
        let _ = a.state();
        let _ = a.wakes();
    }
    assert_eq!(acts.len(), 8, "add the act to this list when you add one");
}

/// **A note is a line on the task, and moves nothing** (#1071, LLD §1):
/// no state, no outcome, nobody woken.
#[test]
fn a_note_is_a_line_and_moves_nothing() {
    let t = Tasks::open(&scratch("noted")).unwrap();
    let made = t
        .create(NewRow {
            conv: crate::ids::ConvId("room".into()),
            by: Some(yuki()),
            verb: Verb::Do,
            pointer: Pointer::new("tent").unwrap(),
            to: j2(),
            note: Some("pack the tent".into()),
            ..Default::default()
        })
        .unwrap();
    let note = act_from("note", Some("the blue one".into()), None, Vec::new()).unwrap();
    assert_eq!(
        note,
        TaskAct::Noted {
            text: "the blue one".into()
        }
    );
    assert_eq!(note.wakes(), Wakes::Nobody);
    assert_eq!(note.state(), None);
    let before = t.row_raw(&made.id).unwrap().unwrap();
    let tr = t.append(&made.id, &made.conv, Some(yuki()), note).unwrap();
    let r = t.row_raw(&made.id).unwrap().unwrap();
    assert_eq!(r.state, before.state, "it moved nothing");
    assert_eq!(r.outcome_note, before.outcome_note, "and is no outcome");
    let last = r.notes.last().unwrap();
    assert_eq!(
        (last.act, last.text.as_str(), &last.by),
        ("noted", "the blue one", &Some(yuki()))
    );
    assert!(
        crate::wake::wakes_for(&[tr], &[r]).is_empty(),
        "nobody woken"
    );
}

#[test]
fn a_note_says_something_and_is_not_too_long() {
    assert!(act_from("note", None, None, Vec::new()).is_err());
    assert!(act_from("note", Some("  ".into()), None, Vec::new()).is_err());
    assert!(act_from("note", Some("x".repeat(NOTE_MAX + 1)), None, Vec::new()).is_err());
    assert!(act_from("note", Some("x".repeat(NOTE_MAX)), None, Vec::new()).is_ok());
}

/// **A title edit** (#1070, LLD §1): checked as a title is, set on the
/// row, and whose words it is now follows whoever retitled it.
#[test]
fn a_title_edit_retitles_and_says_whose_words() {
    let t = Tasks::open(&scratch("retitle")).unwrap();
    let made = t
        .create(NewRow {
            conv: crate::ids::ConvId("room".into()),
            by: Some(j2()),
            verb: Verb::Do,
            pointer: Pointer::new("tent").unwrap(),
            to: yuki(),
            ..Default::default()
        })
        .unwrap();
    let edit = retitle("  pack the blue tent ").unwrap();
    assert_eq!(
        edit,
        TaskAct::Edited {
            due: None,
            repeat: None,
            notes: None,
            title: Some(Change::Set {
                to: "pack the blue tent".into()
            }),
        }
    );
    t.append(&made.id, &made.conv, Some(yuki()), edit).unwrap();
    let r = t.row_raw(&made.id).unwrap().unwrap();
    assert_eq!(r.headline(), "pack the blue tent");
    assert_eq!(r.titler(), Some(&yuki()), "Yuki's words now, not j2's");
}

/// **A title is legible** (deploy's review, as #1187's `one_line`):
/// control characters other than the line breaks it refuses, and the
/// bidi-format marks, are dropped; a title that is nothing else is none.
/// A joiner stays, so an emoji sequence does.
#[test]
fn a_title_drops_control_and_bidi_format_characters() {
    assert_eq!(
        title("pay \u{202E}fdp.exe\u{202C} the bill\u{1B}[0m").unwrap(),
        "pay fdp.exe the bill[0m"
    );
    assert_eq!(
        title("call\u{200F} the bank\u{7}").unwrap(),
        "call the bank"
    );
    assert_eq!(
        title("feed the \u{1F408}\u{200D}\u{2B1B}").unwrap(),
        "feed the \u{1F408}\u{200D}\u{2B1B}"
    );
    assert!(title("\u{202E}\u{2066}\u{1B}").is_err(), "nothing left");
    assert!(
        title("two\u{2028}lines").is_err(),
        "a line break is still refused"
    );
}

#[test]
fn a_title_is_checked_and_never_cleared() {
    assert!(retitle("").is_err());
    assert!(retitle("two\nlines").is_err());
    assert!(retitle(&"x".repeat(TITLE_MAX + 1)).is_err());
    assert!(
        retitle(&"x".repeat(300)).is_ok(),
        "up to 300 characters (Yuki, 2026-10-23)"
    );
    assert!(retitle(&"x".repeat(301)).is_err());
    let t = Tasks::open(&scratch("retitle-clear")).unwrap();
    let made = t
        .create(NewRow {
            conv: crate::ids::ConvId("room".into()),
            by: Some(j2()),
            verb: Verb::Do,
            pointer: Pointer::new("tent").unwrap(),
            to: yuki(),
            ..Default::default()
        })
        .unwrap();
    t.append(
        &made.id,
        &made.conv,
        Some(yuki()),
        retitle("pack it").unwrap(),
    )
    .unwrap();
    // Nothing writes a Clear; one read back changes nothing.
    t.append(
        &made.id,
        &made.conv,
        Some(yuki()),
        TaskAct::Edited {
            due: None,
            repeat: None,
            notes: None,
            title: Some(Change::Clear),
        },
    )
    .unwrap();
    assert_eq!(t.row_raw(&made.id).unwrap().unwrap().headline(), "pack it");
}

/// **Who ended a row and when, and who handed it on** (issues' request
/// for the page, 2026-10-15): derived, and a note after the end moves
/// neither.
#[test]
fn a_row_says_who_ended_it_and_who_handed_it_on() {
    let t = Tasks::open(&scratch("ended-by")).unwrap();
    let made = t
        .create(NewRow {
            conv: crate::ids::ConvId("room".into()),
            by: Some(yuki()),
            verb: Verb::Do,
            pointer: Pointer::new("tent").unwrap(),
            to: j2(),
            ..Default::default()
        })
        .unwrap();
    let row = || t.row_raw(&made.id).unwrap().unwrap();
    assert_eq!((row().ended_by, row().ended_at), (None, 0));
    let closed = t
        .append(
            &made.id,
            &made.conv,
            Some(j2()),
            act_from("close", None, None, Vec::new()).unwrap(),
        )
        .unwrap();
    t.append(
        &made.id,
        &made.conv,
        Some(yuki()),
        act_from("note", Some("thanks".into()), None, Vec::new()).unwrap(),
    )
    .unwrap();
    assert_eq!((row().ended_by, row().ended_at), (Some(j2()), closed.at));
    t.append(
        &made.id,
        &made.conv,
        Some(yuki()),
        TaskAct::Reopened { note: None },
    )
    .unwrap();
    assert_eq!((row().ended_by, row().ended_at), (None, 0), "live again");
    for end in ["fail", "decline", "cancel"] {
        let by = if end == "cancel" { yuki() } else { j2() };
        t.append(
            &made.id,
            &made.conv,
            Some(by.clone()),
            act_from(end, Some("why".into()), None, Vec::new()).unwrap(),
        )
        .unwrap();
        assert_eq!(row().ended_by, Some(by), "{end}");
        t.append(
            &made.id,
            &made.conv,
            Some(yuki()),
            TaskAct::Reopened { note: None },
        )
        .unwrap();
    }
    let handed = t
        .append(
            &made.id,
            &made.conv,
            Some(yuki()),
            TaskAct::reassigned(j1()),
        )
        .unwrap();
    t.append(
        &made.id,
        &made.conv,
        Some(yuki()),
        act_from(
            "note",
            Some("the poles are in the shed".into()),
            None,
            Vec::new(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        (row().handed_by, row().handed_at),
        (Some(yuki()), handed.at),
        "a later note moves neither"
    );
    // **Live again by a hand-on, too** (the final review's I4): said not
    // to be theirs, then asked of someone else, it has ended for nobody.
    t.append(
        &made.id,
        &made.conv,
        Some(j1()),
        act_from("decline", Some("not mine".into()), None, Vec::new()).unwrap(),
    )
    .unwrap();
    assert_eq!(row().ended_by, Some(j1()));
    t.append(
        &made.id,
        &made.conv,
        Some(yuki()),
        TaskAct::reassigned(j2()),
    )
    .unwrap();
    assert_eq!(row().state, State::Open);
    assert_eq!((row().ended_by, row().ended_at), (None, 0), "live again");
}

/// **A row's lines** (#1071, LLD §6): its notes and, from before them,
/// its comments -- apart from what each act said.
#[test]
fn lines_include_old_comments() {
    let t = Tasks::open(&scratch("lines")).unwrap();
    let made = t
        .create(NewRow {
            conv: crate::ids::ConvId("room".into()),
            by: Some(yuki()),
            verb: Verb::Do,
            pointer: Pointer::new("tent").unwrap(),
            to: j2(),
            note: Some("pack the tent".into()),
            ..Default::default()
        })
        .unwrap();
    for (by, act) in [
        (
            yuki(),
            TaskAct::Commented {
                text: "an old comment".into(),
            },
        ),
        (
            yuki(),
            TaskAct::Noted {
                text: "a note".into(),
            },
        ),
        (j2(), act_from("claim", None, None, Vec::new()).unwrap()),
    ] {
        t.append(&made.id, &made.conv, Some(by), act).unwrap();
    }
    let r = t.row_raw(&made.id).unwrap().unwrap();
    let lines: Vec<&str> = r.lines(20).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(lines, ["an old comment", "a note"]);
    let acts: Vec<&str> = r.act_notes(5).iter().map(|n| n.act).collect();
    assert_eq!(acts, ["asked"], "the ask, and no line");
}

#[test]
fn lines_are_the_last_ones() {
    let t = Tasks::open(&scratch("lines-last")).unwrap();
    let made = t
        .create(NewRow {
            conv: crate::ids::ConvId("room".into()),
            by: Some(yuki()),
            verb: Verb::Do,
            pointer: Pointer::new("tent").unwrap(),
            to: j2(),
            ..Default::default()
        })
        .unwrap();
    for k in 0..25 {
        t.append(
            &made.id,
            &made.conv,
            Some(yuki()),
            TaskAct::Noted {
                text: format!("n{k}"),
            },
        )
        .unwrap();
    }
    let r = t.row_raw(&made.id).unwrap().unwrap();
    let l = r.lines(20);
    assert_eq!(
        (l.len(), l[0].text.as_str(), l[19].text.as_str()),
        (20, "n5", "n24")
    );
}

#[test]
fn agent_move_authority_and_old_log() {
    let id = TaskId("t2".into());
    let other = Party::Agent {
        instance: InstanceKey::new("mia", "m3"),
    };
    let old: TaskAct =
        serde_json::from_value(serde_json::json!({"act":"reassigned","to":j1()})).unwrap();
    let ts = [
        at_seq("t2", 1, 100, other.clone(), created(j2())),
        at_seq("t2", 2, 200, yuki(), old),
    ];
    let mut row = Row::fold(ts.iter(), &id).unwrap();
    assert_eq!(row.addressee, j1());
    assert_eq!(row.handed_by, Some(yuki()));
    assert_eq!(row.handed_at, 200);
    assert_eq!(row.state, State::Open);
    assert_eq!(
        row.notes.len(),
        Row::fold(ts[..1].iter(), &id).unwrap().notes.len()
    );
    for state in [State::Open, State::Claimed, State::Declined] {
        row.state = state;
        for who in [yuki(), other.clone()] {
            authorize(&row, &who, "move").unwrap();
        }
        assert_eq!(
            authorize(&row, &j1(), "move").is_ok(),
            state != State::Declined
        );
        assert!(authorize(&row, &j2(), "move").is_err());
    }
    for state in [State::Closed, State::Cancelled, State::Failed] {
        row.state = state;
        assert!(authorize(&row, &other, "move")
            .unwrap_err()
            .to_lowercase()
            .contains("reopen it first"));
    }
    row.state = State::Asked;
    assert!(authorize(&row, &other, "move").is_err());
}
