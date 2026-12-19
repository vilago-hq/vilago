use super::*;
use crate::ids::{ConvId, InstanceKey};

fn agent(a: &str) -> Party {
    Party::Agent {
        instance: InstanceKey::new("yuki", a),
    }
}

fn store() -> Tasks {
    Tasks::open(&scratch("vilagoown")).unwrap()
}

/// **Marks fail closed** (#1023, deploy's review of #1111): a store that
/// can't take a mark says so before anything is done, and a mark that
/// fails after the act is held as one until restart.
#[test]
fn marks_fail_closed() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = scratch("marks-closed");
    let t = Tasks::open(&root).unwrap();
    let conv = ConvId("yuki-j1".into());
    let yuki = Party::Human {
        human: crate::ids::HumanId("yuki".into()),
    };
    let make = |p: &str| {
        t.create(NewRow {
            conv: conv.clone(),
            by: Some(agent("j1")),
            verb: Verb::Do,
            pointer: Pointer::new(p).unwrap(),
            to: yuki.clone(),
            ..Default::default()
        })
        .unwrap()
        .id
    };
    assert!(t.can_mark().is_ok(), "nothing written yet");
    let first = make("first");
    t.mark_reduced(std::slice::from_ref(&first)).unwrap();
    let file = root.join("tasks-reduced.jsonl");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
    if std::fs::OpenOptions::new().append(true).open(&file).is_ok() {
        return; // running as root: a read-only file is still writable
    }
    assert!(
        t.can_mark().is_err(),
        "a store that can't take a mark says so"
    );
    let later = make("later");
    assert!(t.mark_reduced(std::slice::from_ref(&later)).is_err());
    assert!(
        t.is_reduced(&later).unwrap(),
        "held as marked though the write failed"
    );
    assert!(t.is_reduced(&first).unwrap());
    let other = make("other");
    assert!(!t.is_reduced(&other).unwrap());
}

/// **Held however the mark fails** (the follow-up's review, M1): a store
/// that can't even be read holds the rows too, and they read reduced
/// once it reads again.
#[test]
fn a_mark_that_cannot_read_its_store_is_held() {
    let root = scratch("marks-unread");
    let t = Tasks::open(&root).unwrap();
    let yuki = Party::Human {
        human: crate::ids::HumanId("yuki".into()),
    };
    let id = t
        .create(NewRow {
            conv: ConvId("yuki-j1".into()),
            by: Some(agent("j1")),
            verb: Verb::Do,
            pointer: Pointer::new("x").unwrap(),
            to: yuki,
            ..Default::default()
        })
        .unwrap()
        .id;
    let file = root.join("tasks-reduced.jsonl");
    std::fs::create_dir_all(&file).unwrap();
    assert!(t.mark_reduced(std::slice::from_ref(&id)).is_err());
    std::fs::remove_dir(&file).unwrap();
    assert!(
        t.is_reduced(&id).unwrap(),
        "held though its store couldn't be read"
    );
}

/// **A handle knows exactly what it wrote** (#1023): what a tool call's
/// own handle raised or acted on, and nothing another handle wrote in the
/// meantime -- the person's tap on another card, say (the final review's
/// I4).
#[test]
fn a_handle_knows_exactly_what_it_wrote() {
    let root = scratch("touched");
    let (call, board) = (Tasks::open(&root).unwrap(), Tasks::open(&root).unwrap());
    let conv = ConvId("yuki-j1".into());
    let yuki = Party::Human {
        human: crate::ids::HumanId("yuki".into()),
    };
    let make = |t: &Tasks, p: &str| {
        t.create(NewRow {
            conv: conv.clone(),
            by: Some(agent("j1")),
            verb: Verb::Do,
            pointer: Pointer::new(p).unwrap(),
            to: yuki.clone(),
            ..Default::default()
        })
        .unwrap()
        .id
    };
    let old = make(&board, "old");
    let raised = make(&call, "raised");
    let tapped = make(&board, "tapped");
    board
        .append(&tapped, &conv, Some(yuki.clone()), TaskAct::Claimed)
        .unwrap();
    call.append(&old, &conv, Some(yuki.clone()), TaskAct::Claimed)
        .unwrap();
    call.append(&raised, &conv, Some(agent("j1")), TaskAct::Claimed)
        .unwrap();
    assert_eq!(call.touched(), vec![raised.clone(), old.clone()]);
    assert_eq!(call.mark_reduced(&call.touched()).unwrap(), 2);
    assert_eq!(
        call.mark_reduced(&call.touched()).unwrap(),
        0,
        "marked once"
    );
    assert!(board.is_reduced(&raised).unwrap() && board.is_reduced(&old).unwrap());
    assert!(!board.is_reduced(&tapped).unwrap(), "the tap in between");
}

/// **What a marked row reaches reads reduced** (#1023): a repeat of it, a
/// child of one, and a row that waits on one (the final review's I2) --
/// never a row that only someone else's row leads to.
#[test]
fn what_a_marked_row_reaches_reads_reduced() {
    let t = store();
    let conv = ConvId("yuki-j1".into());
    let yuki = Party::Human {
        human: crate::ids::HumanId("yuki".into()),
    };
    let make = |p: &str| {
        t.create(NewRow {
            conv: conv.clone(),
            by: Some(agent("j1")),
            verb: Verb::Do,
            pointer: Pointer::new(p).unwrap(),
            to: yuki.clone(),
            ..Default::default()
        })
        .unwrap()
        .id
    };
    let (ring, theirs) = (make("ring"), make("theirs"));
    assert!(!t.is_reduced(&ring).unwrap(), "nothing is marked yet");
    t.mark_reduced(std::slice::from_ref(&ring)).unwrap();
    let raise = |r: NewRow, after: Vec<TaskId>| {
        t.create_checked(
            NewRow {
                conv: conv.clone(),
                by: Some(yuki.clone()),
                verb: Verb::Do,
                pointer: Pointer::new("next").unwrap(),
                to: yuki.clone(),
                after,
                ..r
            },
            |_| Ok(()),
        )
        .unwrap()
        .id
    };
    let again = raise(
        NewRow {
            repeats: Some(ring.clone()),
            ..Default::default()
        },
        vec![],
    );
    let again2 = raise(
        NewRow {
            repeats: Some(again.clone()),
            ..Default::default()
        },
        vec![],
    );
    let child = raise(
        NewRow {
            parent: Some(again2.clone()),
            ..Default::default()
        },
        vec![],
    );
    let waits = raise(NewRow::default(), vec![theirs.clone(), child.clone()]);
    assert!(t.is_reduced(&again2).unwrap(), "a repeat of a repeat");
    assert!(t.is_reduced(&child).unwrap(), "a child");
    assert!(t.is_reduced(&waits).unwrap(), "a row waiting on one");
    assert!(!t.is_reduced(&theirs).unwrap());
    let plain = raise(
        NewRow {
            parent: Some(theirs.clone()),
            ..Default::default()
        },
        vec![theirs.clone()],
    );
    assert!(!t.is_reduced(&plain).unwrap());
}

/// **A row opens a flow only when it is one of [`FLOWS`]** (#804): any
/// other value is refused when written, and read as none from a line on
/// disk -- one a later version wrote, naming a flow this one lacks.
#[test]
fn a_row_opens_only_a_flow_on_the_list() {
    let t = store();
    let conv = ConvId("yuki-j1".into());
    let make = |opens: &str| {
        t.create_checked(
            NewRow {
                conv: conv.clone(),
                by: Some(Party::Agent {
                    instance: crate::ids::InstanceKey::new("yuki", "j1"),
                }),
                verb: Verb::Do,
                pointer: Pointer::new("chat").unwrap(),
                to: Party::Human {
                    human: crate::ids::HumanId("yuki".into()),
                },
                opens: Some(opens.to_string()),
                ..Default::default()
            },
            |_| Ok(()),
        )
    };
    // The Ideas list (#1001): an invited person's "learn about ideas".
    assert!(is_a_flow("ideas"));
    let good = make("new-agent").unwrap().id;
    assert_eq!(
        t.row(&good).unwrap().unwrap().opens.as_deref(),
        Some("new-agent")
    );
    let e = make("javascript:alert(1)").unwrap_err();
    assert!(format!("{e:#}").contains("is not a flow"), "{e:#}");
    let line = r#"{"id":"t9","seq":99,"at":1759500000,"conv":"yuki-j1","by":null,"act":{"act":"created","verb":"do","pointer":"chat","to":{"party":"human","human":"yuki"},"note":null,"opens":"setup-later"}}"#;
    let path = t.entries.path().to_path_buf();
    let had = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{had}{line}\n")).unwrap();
    let later = t
        .row(&TaskId("t9".into()))
        .unwrap()
        .expect("the line reads");
    assert_eq!(later.opens, None);
}

/// **A refused check writes nothing, and its error comes back as is.**
/// The check sees the rows as they are under the lock, including one
/// created a moment ago through a different `Tasks` on the same file.
#[test]
fn a_checked_create_writes_nothing_when_the_check_refuses() {
    let t = store();
    let other = Tasks::open(t.entries.path().parent().unwrap()).unwrap();
    let conv = ConvId("room".into());
    let p = || Pointer::new("src/a.rs").unwrap();
    other
        .create(NewRow {
            conv: conv.clone(),
            verb: Verb::Review,
            pointer: p(),
            to: agent("j2"),
            ..Default::default()
        })
        .unwrap();
    let mut seen = 0;
    let e = t
        .create_checked(
            NewRow {
                conv: conv.clone(),
                verb: Verb::Review,
                pointer: p(),
                to: agent("j2"),
                ..Default::default()
            },
            |rows| {
                seen = rows.len();
                anyhow::bail!("already there")
            },
        )
        .unwrap_err();
    assert_eq!(e.to_string(), "already there");
    assert_eq!(seen, 1, "the check saw the row the other handle wrote");
    assert_eq!(t.rows().unwrap().len(), 1, "and nothing was written");

    let made = t
        .create_checked(
            NewRow {
                conv: conv.clone(),
                verb: Verb::Do,
                pointer: p(),
                to: agent("j2"),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
    assert_eq!(made.id, TaskId("t2".into()));
    assert_eq!(t.rows().unwrap().len(), 2);
}

/// **Every note on a row is kept, labelled with its act** (#535), and a
/// note of more than 500 characters is refused on the acts' path.
#[test]
fn a_row_keeps_every_note_and_none_is_too_long() {
    let agent = |a: &str| Party::Agent {
        instance: crate::ids::InstanceKey::new("yuki", a),
    };
    let (j1, j2) = (|| agent("j1"), || agent("j2"));
    let p = || Pointer::new("docs/plan.md").unwrap();
    let t = Tasks::open(&crate::test_support::scratch("vilago-notes")).unwrap();
    let conv = ConvId("room1".into());
    let made = t
        .create(NewRow {
            conv: conv.clone(),
            by: Some(j2()),
            verb: Verb::Do,
            pointer: p(),
            to: j1(),
            note: Some("ask".into()),
            ..Default::default()
        })
        .unwrap();
    t.append(&made.id, &conv, Some(j1()), TaskAct::Claimed)
        .unwrap();
    t.append(
        &made.id,
        &conv,
        Some(j1()),
        TaskAct::Closed {
            note: Some("done".into()),
            files: Vec::new(),
            decided: true,
            links: Vec::new(),
        },
    )
    .unwrap();
    let row = t.row(&made.id).unwrap().unwrap();
    let notes: Vec<_> = row
        .notes
        .iter()
        .map(|n| (n.by.clone(), n.act, n.text.as_str()))
        .collect();
    assert_eq!(
        notes,
        [
            (Some(j2()), "asked", "ask"),
            (Some(j1()), "decided", "done")
        ]
    );
    let at_most = "x".repeat(NOTE_MAX);
    assert!(check_note(Some(&at_most)).is_ok());
    let over = "字".repeat(NOTE_MAX + 1);
    let e = act_from("close", Some(over), None, Vec::new()).unwrap_err();
    assert!(e.contains("at most 500 characters; this one is 501"), "{e}");
}

/// **A decision and a failure say why** (#534): refused without a note,
/// and a decision is a close marked `decided`.
#[test]
fn a_decision_and_a_failure_need_a_note() {
    for action in ["decide", "fail"] {
        for note in [None, Some("  ".to_string())] {
            let e = act_from(action, note.clone(), None, Vec::new()).unwrap_err();
            assert!(e.contains("needs a note"), "{action} {note:?}: {e}");
        }
    }
    assert_eq!(
        act_from("decide", Some("OpenRouter".into()), None, Vec::new()).unwrap(),
        TaskAct::Closed {
            note: Some("OpenRouter".into()),
            files: Vec::new(),
            decided: true,
            links: Vec::new(),
        }
    );
    assert_eq!(
        act_from("close", None, None, Vec::new()).unwrap(),
        TaskAct::Closed {
            note: None,
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        },
        "a close needs none, and is not a decision"
    );
}

/// **A product manager is the addressee of almost nothing.**
///
/// MEASURED 2026-09-18: scout raised a row in its own chat with its owner
/// and handed it to j1; `for_party(scout)` was empty, so the card in that
/// chat was blank and the person who had just asked for the work
/// concluded no task had been made. "What is my agent doing" is both
/// halves -- what it owes, and what it asked somebody else for.
#[test]
fn what_an_agent_asked_for_is_part_of_what_it_is_doing() {
    let t = store();
    let conv = ConvId::direct("scout@x", "yuki@x");
    t.create(NewRow {
        conv: conv.clone(),
        by: Some(agent("scout")),
        verb: Verb::Do,
        pointer: Pointer::new("src/space-game/index.html").unwrap(),
        to: agent("j1"),
        ..Default::default()
    })
    .unwrap();

    assert!(
        t.for_party(&agent("scout")).unwrap().is_empty(),
        "the premise: scout is the addressee of nothing"
    );
    let posted = t.posted_by(&agent("scout")).unwrap();
    assert_eq!(posted.len(), 1, "but it asked for this");
    assert_eq!(posted[0].addressee, agent("j1"));
}

/// And the two halves do not double-count a row somebody gave itself,
/// which is what taking work in triage looks like.
#[test]
fn a_row_an_agent_gave_itself_is_one_row_not_two() {
    let t = store();
    let conv = ConvId("crew".into());
    t.create(NewRow {
        conv: conv.clone(),
        by: Some(agent("j1")),
        verb: Verb::Do,
        pointer: Pointer::new("src/x.rs").unwrap(),
        to: agent("j1"),
        ..Default::default()
    })
    .unwrap();
    let (owed, asked) = (
        t.for_party(&agent("j1")).unwrap(),
        t.posted_by(&agent("j1")).unwrap(),
    );
    assert_eq!(owed.len(), 1);
    assert_eq!(asked.len(), 1);
    assert_eq!(owed[0].id, asked[0].id, "the same row, seen twice");
}
