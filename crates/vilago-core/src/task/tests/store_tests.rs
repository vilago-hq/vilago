use super::*;
use crate::ids::{ConvId, InstanceKey};

fn tmp() -> std::path::PathBuf {
    crate::test_support::scratch("vilagotasks")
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

fn create(to: Party) -> TaskAct {
    TaskAct::Created {
        follows: Vec::new(),
        within: None,
        approval: None,
        title: None,
        verb: Verb::Review,
        pointer: Pointer::new("issue/42").unwrap(),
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
fn a_hand_records_their_words_without_changing_the_fold() {
    let made = NewRow {
        by: Some(agent("j1")),
        to: agent("j3"),
        ..Default::default()
    }
    .made(1, 100);
    let moved = Transition {
        act: TaskAct::reassigned(agent("j5")),
        seq: 2,
        ..made.clone()
    };
    let old = [made, moved];
    let tagged = old.each_ref().map(|hand| {
        let mut line = serde_json::to_value(hand).unwrap();
        assert!(line["act"].get("from_their_words").is_none());
        assert_eq!(
            serde_json::from_value::<Transition>(line.clone()).unwrap(),
            *hand
        );
        line["act"]["from_their_words"] = true.into();
        let read: Transition = serde_json::from_value(line.clone()).unwrap();
        assert_eq!(serde_json::to_value(&read).unwrap(), line);
        read
    });
    let id = &old[0].id;
    assert_eq!(Row::fold(&old, id), Row::fold(&tagged, id));
    assert_eq!(crate::handoffs_since_a_person(&tagged, id), 2);
}

#[test]
fn a_task_can_be_assigned_to_an_agent_who_is_not_in_the_chat() {
    // THE reason this store is separate. Posted in "planning", where scout
    // is not a member; scout finds it anyway, because a task is not a thing
    // that lives in a room.
    let t = Tasks::open(&tmp()).unwrap();
    let planning = ConvId("planning".into());
    let id = TaskId("t1".into());
    t.append(&id, &planning, Some(yuki()), create(agent("j2")))
        .unwrap();

    let mine = t.for_party(&agent("j2")).unwrap();
    assert_eq!(
        mine.len(),
        1,
        "scout is on the hook, whatever room it is in"
    );
    assert_eq!(mine[0].pointer, Pointer::new("issue/42").unwrap());
}

#[test]
fn one_task_gathers_transitions_from_several_conversations() {
    // The cross-chat link: asked for in one room, worked in another, and
    // still one row. Folding out of a single timeline could not express it.
    let t = Tasks::open(&tmp()).unwrap();
    let (planning, dm) = (ConvId("planning".into()), ConvId::direct("yuki@x", "j2@x"));
    let id = TaskId("t2".into());
    t.append(&id, &planning, Some(yuki()), create(agent("j2")))
        .unwrap();
    t.append(&id, &dm, Some(agent("j2")), TaskAct::Claimed)
        .unwrap();
    t.append(
        &id,
        &dm,
        Some(agent("j2")),
        TaskAct::Closed {
            decided: false,
            note: Some("done".into()),
            files: Vec::new(),
            links: Vec::new(),
        },
    )
    .unwrap();

    let row = t.row(&id).unwrap().unwrap();
    assert_eq!(row.state, State::Closed);
    // And both rooms show it, because both are part of its life.
    assert_eq!(
        t.board_for(&planning).unwrap().len(),
        1,
        "where it was asked for"
    );
    assert_eq!(t.board_for(&dm).unwrap().len(), 1, "where it was worked");
}

#[test]
fn was_it_done_and_who_did_it_are_answerable() {
    // The questions the separation exists for. Prose in a chat cannot
    // answer either.
    let t = Tasks::open(&tmp()).unwrap();
    let conv = ConvId("c".into());
    let id = TaskId("t3".into());
    t.append(&id, &conv, Some(yuki()), create(agent("j2")))
        .unwrap();
    t.append(&id, &conv, Some(agent("j2")), TaskAct::Claimed)
        .unwrap();
    t.append(
        &id,
        &conv,
        Some(agent("j1")),
        TaskAct::Closed {
            decided: false,
            note: None,
            files: Vec::new(),
            links: Vec::new(),
        },
    )
    .unwrap();

    let row = t.row(&id).unwrap().unwrap();
    assert_eq!(row.state, State::Closed, "was it done: yes");

    let hist = t.history(&id).unwrap();
    let closer = hist
        .iter()
        .find(|h| matches!(h.act, TaskAct::Closed { .. }))
        .unwrap();
    assert_eq!(
        closer.by,
        Some(agent("j1")),
        "who did it: the PA, not the claimer"
    );
    assert_eq!(closer.conv, conv, "and where");
}

#[test]
fn a_reassignment_moves_which_party_is_on_the_hook() {
    let t = Tasks::open(&tmp()).unwrap();
    let conv = ConvId("c".into());
    let id = TaskId("t4".into());
    t.append(&id, &conv, Some(yuki()), create(agent("j2")))
        .unwrap();
    t.append(&id, &conv, Some(yuki()), TaskAct::reassigned(agent("j1")))
        .unwrap();

    assert!(
        t.for_party(&agent("j2")).unwrap().is_empty(),
        "no longer j2's"
    );
    assert_eq!(t.for_party(&agent("j1")).unwrap().len(), 1);
    assert_eq!(t.posted_by(&yuki()).unwrap().len(), 1, "still yuki's ask");
}

#[test]
fn a_board_shows_only_the_tasks_that_touched_that_conversation() {
    // Not every task everywhere: n-way's #1187 is that every board,
    // including pair channels the reader is not party to, was readable by
    // any agent. Scope it at the query.
    let t = Tasks::open(&tmp()).unwrap();
    let (a, b) = (ConvId("a".into()), ConvId("b".into()));
    t.append(&TaskId("x".into()), &a, Some(yuki()), create(agent("j2")))
        .unwrap();
    t.append(&TaskId("y".into()), &b, Some(yuki()), create(agent("j2")))
        .unwrap();
    assert_eq!(t.board_for(&a).unwrap().len(), 1);
    assert_eq!(t.board_for(&b).unwrap().len(), 1);
    assert_eq!(
        t.rows().unwrap().len(),
        2,
        "both exist; neither board shows both"
    );
}

#[test]
fn rows_are_newest_activity_first() {
    let t = Tasks::open(&tmp()).unwrap();
    let conv = ConvId("c".into());
    t.append(
        &TaskId("old".into()),
        &conv,
        Some(yuki()),
        create(agent("j2")),
    )
    .unwrap();
    t.append(
        &TaskId("new".into()),
        &conv,
        Some(yuki()),
        create(agent("j2")),
    )
    .unwrap();
    t.append(
        &TaskId("old".into()),
        &conv,
        Some(agent("j2")),
        TaskAct::Claimed,
    )
    .unwrap();
    assert_eq!(
        t.rows().unwrap()[0].id,
        TaskId("old".into()),
        "newest ACTIVITY"
    );
}

#[test]
fn concurrent_task_writers_neither_interleave_nor_collide() {
    // The store is deliberately shared across conversations -- that is the
    // whole point of it being separate from any one timeline -- so two
    // rooms moving tasks at once is the DESIGNED shape, not an edge case.
    // Inheriting the timeline's fix does not pin it here; this does.
    use std::sync::Arc;
    let root = Arc::new(tmp());
    const WRITERS: usize = 8;
    const EACH: usize = 20;

    let mut hs = Vec::new();
    for w in 0..WRITERS {
        let root = Arc::clone(&root);
        hs.push(std::thread::spawn(move || {
            let ts = Tasks::open(&root).unwrap();
            for i in 0..EACH {
                ts.append(
                    &TaskId(format!("t{w}-{i}")),
                    &ConvId(format!("room{w}")),
                    None,
                    TaskAct::Claimed,
                )
                .unwrap();
            }
        }));
    }
    for h in hs {
        h.join().unwrap();
    }

    // Read the RAW file: all() skips a torn line, which is the silence
    // being tested for.
    let ts = Tasks::open(&root).unwrap();
    let raw = std::fs::read_to_string(ts.path()).unwrap();
    let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), WRITERS * EACH, "every append must be one line");
    let mut seqs = Vec::new();
    for l in &lines {
        let tr: Transition = serde_json::from_str(l)
            .unwrap_or_else(|e| panic!("a torn line is unreadable forever: {e}\n{l}"));
        seqs.push(tr.seq);
    }
    let before = seqs.len();
    seqs.sort_unstable();
    seqs.dedup();
    assert_eq!(seqs.len(), before, "every transition needs its own seq");
}

#[test]
fn a_task_file_this_build_cannot_read_is_an_error_not_an_empty_board() {
    // This used to warn to stderr per line and return what survived, so a
    // format change read as "there are no tasks": every row silently
    // forgotten, and the next append renumbering from 1 over them.
    let root = tmp();
    let ts = Tasks::open(&root).unwrap();
    ts.append(
        &TaskId("t1".into()),
        &ConvId("room".into()),
        None,
        TaskAct::Claimed,
    )
    .unwrap();
    std::fs::write(ts.path(), "{\"from\":\"a future build\"}\n").unwrap();

    let err = Tasks::open(&root).unwrap().all().unwrap_err();
    assert!(
        err.to_string().contains("can read none of them"),
        "must refuse, got: {err}"
    );
}

/// **`apply` writes only what is still allowed** (#1604; #1529, B7): a
/// close read as allowed, by a row that ended before it was written, isn't
/// written over the end. "No such task" is said apart.
#[test]
fn apply_refuses_a_row_that_ended_since_it_was_read() {
    let home = tmp();
    let t = Tasks::open(&home).unwrap();
    let names = crate::test_support::HumansBuilder::new()
        .person("yuki")
        .at("yuki@x")
        .agent("j1")
        .agent("j2")
        .build();
    let standing = crate::workasks::Standing::open(&home);
    let room = ConvId("crew1".into());
    let id = t.append(
        &TaskId("t1".into()),
        &room,
        Some(agent("j2")),
        create(agent("j1")),
    );
    let id = id.unwrap().id;
    let read = t.row(&id).unwrap().unwrap();
    assert!(authorize(&read, &agent("j1"), "close").is_ok());
    let close = |note: &str| act_from("close", Some(note.into()), None, Vec::new()).unwrap();
    t.append(&id, &room, Some(agent("j1")), close("first"))
        .unwrap();
    let again = t.apply(
        &id,
        &room,
        &agent("j1"),
        Action::Close,
        close("second"),
        Some(&names),
        Some(&standing),
    );
    match again {
        Err(ApplyRefused::Not(why)) => assert_eq!(why, super::authority::ALREADY_ENDED),
        other => panic!("{other:?}"),
    }
    let closes = t
        .history(&id)
        .unwrap()
        .iter()
        .filter(|tr| matches!(tr.act, TaskAct::Closed { .. }))
        .count();
    assert_eq!(closes, 1);
    assert!(matches!(
        t.apply(
            &TaskId("t9".into()),
            &room,
            &agent("j1"),
            Action::Close,
            close("x"),
            Some(&names),
            Some(&standing)
        ),
        Err(ApplyRefused::NoTask)
    ));
}

/// **Two closes at once write one** (#1604): each `apply` asks under the
/// store's lock, so the second finds the row the first ended. Checked
/// before the lock, both would pass and both be written.
#[test]
fn of_two_closes_at_once_apply_writes_one() {
    let home = tmp();
    let room = ConvId("crew1".into());
    let t = Tasks::open(&home).unwrap();
    for round in 0..20 {
        let id = t
            .append(
                &TaskId(format!("t{round}")),
                &room,
                Some(agent("j2")),
                create(agent("j1")),
            )
            .unwrap()
            .id;
        let go = std::sync::Arc::new(std::sync::Barrier::new(2));
        let wrote = (0..2)
            .map(|n| {
                let (home, room, id, go) = (home.clone(), room.clone(), id.clone(), go.clone());
                std::thread::spawn(move || {
                    let t = Tasks::open(&home).unwrap();
                    let names = crate::test_support::HumansBuilder::new()
                        .person("yuki")
                        .at("yuki@x")
                        .agent("j1")
                        .agent("j2")
                        .build();
                    let standing = crate::workasks::Standing::open(&home);
                    let act =
                        act_from("close", Some(format!("close {n}")), None, Vec::new()).unwrap();
                    go.wait();
                    t.apply(
                        &id,
                        &room,
                        &agent("j1"),
                        Action::Close,
                        act,
                        Some(&names),
                        Some(&standing),
                    )
                    .is_ok()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|wrote| *wrote)
            .count();
        assert_eq!(wrote, 1, "round {round}");
    }
}

/// **A `NewRow` that says only what the old `create` took makes the row it
/// made** (code review E7, #1698): its room, poster, verb, pointer,
/// addressee and note, with `NewRow::default()` for the rest, is written as
/// `create` wrote it before -- every other field empty, its id its seq --
/// through `create` and `create_checked` alike.
#[test]
fn a_new_row_with_the_old_creates_fields_makes_the_same_row() {
    let t = Tasks::open(&tmp()).unwrap();
    let planning = ConvId("planning".into());
    let row = NewRow {
        conv: planning.clone(),
        by: Some(yuki()),
        verb: Verb::Review,
        pointer: Pointer::new("issue/42").unwrap(),
        to: agent("j2"),
        note: Some("before Friday".into()),
        ..NewRow::default()
    };
    let made = t.create(row.clone()).unwrap();
    let checked = t.create_checked(row, |_| Ok(())).unwrap();
    for m in [&made, &checked] {
        assert_eq!(
            m,
            &Transition {
                id: TaskId(format!("t{}", m.seq)),
                seq: m.seq,
                at: m.at,
                conv: planning.clone(),
                by: Some(yuki()),
                act: create(agent("j2")),
            }
        );
    }
    assert_eq!(t.all().unwrap(), [made, checked], "and as stored");
}
