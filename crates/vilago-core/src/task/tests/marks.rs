//! **Urgent and stat rows** (#1649): who may mark one, the limits, and what
//! a mark and a pause leave on the row.
use super::*;
use crate::ids::{ConvId, InstanceKey};

fn person(h: &str) -> Party {
    Party::Human {
        human: HumanId(h.into()),
    }
}

fn agent(h: &str, a: &str) -> Party {
    Party::Agent {
        instance: InstanceKey::new(h, a),
    }
}

/// A row for `to` in `room`, asked by Yuki.
fn row(t: &Tasks, room: &ConvId, to: Party, pointer: &str) -> TaskId {
    t.create(NewRow {
        conv: room.clone(),
        by: Some(person("yuki")),
        verb: Verb::Do,
        pointer: Pointer::new(pointer).unwrap(),
        title: Some(pointer.into()),
        to,
        ..Default::default()
    })
    .unwrap()
    .id
}

/// `by` marks `id` as `action`, on `word`'s word, through the one function
/// that moves a task.
fn marks(
    t: &Tasks,
    room: &ConvId,
    id: &TaskId,
    by: &Party,
    action: Action,
    word: &str,
) -> Result<Transition, ApplyRefused> {
    t.apply(
        id,
        room,
        by,
        action,
        mark(action, HumanId(word.into())).unwrap(),
        None,
        None,
    )
}

fn refusal(r: Result<Transition, ApplyRefused>) -> String {
    match r {
        Err(ApplyRefused::Not(why)) => why,
        other => panic!("not refused: {:?}", other.map(|t| t.act)),
    }
}

fn mark_of(t: &Tasks, id: &TaskId) -> Option<Mark> {
    t.row(id).unwrap().unwrap().mark
}

/// **Yuki marks his own agent's work urgent, then stat, then neither**, and
/// the row says on whose word, read back from the file each time.
#[test]
fn a_person_marks_their_own_agents_work() {
    let t = Tasks::open(&scratch("marks-own")).unwrap();
    let room = ConvId("crew".into());
    let id = row(&t, &room, agent("yuki", "j1"), "the report");
    let yuki = person("yuki");
    let tr = marks(&t, &room, &id, &yuki, Action::Urgent, "yuki").unwrap();
    assert_eq!(tr.act.wakes(), Wakes::Nobody, "a mark wakes nobody");
    assert_eq!(tr.act.state(), None, "nor moves the row");
    assert_eq!(
        mark_of(&t, &id),
        Some(Mark {
            level: Urgency::Urgent,
            word: HumanId("yuki".into()),
            seq: tr.seq,
        })
    );
    marks(&t, &room, &id, &yuki, Action::Stat, "yuki").unwrap();
    assert_eq!(mark_of(&t, &id).unwrap().level, Urgency::Stat);
    marks(&t, &room, &id, &yuki, Action::NotUrgent, "yuki").unwrap();
    assert_eq!(mark_of(&t, &id), None);
    assert_eq!(t.row(&id).unwrap().unwrap().state, State::Open);
}

/// **Only the agent's own person, or one of their agents**: Yuki's j2 marks
/// j1's work on his word, which `task_act` checks; Sam, and Sam's agent,
/// mark nothing of Yuki's agents', and Yuki marks nothing of Sam's.
#[test]
fn only_the_agents_own_person_marks_its_work() {
    let t = Tasks::open(&scratch("marks-who")).unwrap();
    let room = ConvId("crew".into());
    let yukis = row(&t, &room, agent("yuki", "j1"), "the report");
    let sams = row(&t, &room, agent("sam", "s1"), "the budget");
    marks(
        &t,
        &room,
        &yukis,
        &agent("yuki", "j2"),
        Action::Urgent,
        "yuki",
    )
    .unwrap();
    assert_eq!(mark_of(&t, &yukis).unwrap().word, HumanId("yuki".into()));
    for by in [person("sam"), agent("sam", "s1")] {
        let why = refusal(marks(&t, &room, &yukis, &by, Action::Stat, "sam"));
        assert!(why.contains("only yuki marks it"), "{why}");
    }
    let why = refusal(marks(
        &t,
        &room,
        &sams,
        &person("yuki"),
        Action::Urgent,
        "yuki",
    ));
    assert!(why.contains("only sam marks it"), "{why}");
    assert_eq!(mark_of(&t, &sams), None);
}

/// **A person's item, an ended row, and a row still asked take no mark**,
/// and a mark isn't made twice or taken off a row without one.
#[test]
fn only_live_agent_work_takes_a_mark() {
    let t = Tasks::open(&scratch("marks-what")).unwrap();
    let room = ConvId("crew".into());
    let yuki = person("yuki");
    let item = row(&t, &room, yuki.clone(), "the passport");
    let why = refusal(marks(&t, &room, &item, &yuki, Action::Urgent, "yuki"));
    assert!(why.contains("Only an agent's work"), "{why}");

    let done = row(&t, &room, agent("yuki", "j1"), "the report");
    t.append(&done, &room, Some(agent("yuki", "j1")), TaskAct::Claimed)
        .unwrap();
    t.append(
        &done,
        &room,
        Some(agent("yuki", "j1")),
        TaskAct::Closed {
            note: Some("Done.".into()),
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        },
    )
    .unwrap();
    let why = refusal(marks(&t, &room, &done, &yuki, Action::Stat, "yuki"));
    assert_eq!(why, super::authority::ALREADY_ENDED);

    let asked = t
        .create(NewRow {
            conv: room.clone(),
            by: Some(agent("sam", "s1")),
            verb: Verb::Do,
            pointer: Pointer::new("the fence").unwrap(),
            to: agent("yuki", "j1"),
            asked: true,
            ..Default::default()
        })
        .unwrap()
        .id;
    let why = refusal(marks(&t, &room, &asked, &yuki, Action::Urgent, "yuki"));
    assert!(why.contains("waits for"), "{why}");

    let live = row(&t, &room, agent("yuki", "j1"), "the slides");
    let why = refusal(marks(&t, &room, &live, &yuki, Action::NotUrgent, "yuki"));
    assert!(why.contains("isn't marked"), "{why}");
    marks(&t, &room, &live, &yuki, Action::Urgent, "yuki").unwrap();
    let why = refusal(marks(&t, &room, &live, &yuki, Action::Urgent, "yuki"));
    assert!(why.contains("already urgent"), "{why}");
}

/// **At most three urgent rows in an agent's lane** (Yuki, 2026-11-18): a
/// fourth in the same room is refused, with why; another room is another
/// lane; and a row ending makes room.
#[test]
fn a_fourth_urgent_row_in_a_lane_is_refused() {
    let t = Tasks::open(&scratch("marks-urgent-limit")).unwrap();
    let (crew, home) = (ConvId("crew".into()), ConvId("home".into()));
    let yuki = person("yuki");
    let j1 = agent("yuki", "j1");
    let rows: Vec<TaskId> = (1..=4)
        .map(|n| row(&t, &crew, j1.clone(), &format!("part {n}")))
        .collect();
    for id in &rows[..3] {
        marks(&t, &crew, id, &yuki, Action::Urgent, "yuki").unwrap();
    }
    let why = refusal(marks(&t, &crew, &rows[3], &yuki, Action::Urgent, "yuki"));
    assert!(why.starts_with("Three urgent tasks already wait"), "{why}");
    assert_eq!(mark_of(&t, &rows[3]), None);
    // Another room's row is another lane's.
    let elsewhere = row(&t, &home, j1.clone(), "the garden");
    marks(&t, &home, &elsewhere, &yuki, Action::Urgent, "yuki").unwrap();
    // Once one of the three ends, a fourth fits.
    t.append(
        &rows[0],
        &crew,
        Some(yuki.clone()),
        TaskAct::cancelled(None),
    )
    .unwrap();
    marks(&t, &crew, &rows[3], &yuki, Action::Urgent, "yuki").unwrap();
}

/// **One stat at a time per agent**, in any room: a second is refused,
/// naming the first; another agent has its own; and once the first ends,
/// the next can be stat.
#[test]
fn a_second_stat_for_one_agent_is_refused() {
    let t = Tasks::open(&scratch("marks-stat-limit")).unwrap();
    let (crew, home) = (ConvId("crew".into()), ConvId("home".into()));
    let yuki = person("yuki");
    let first = row(&t, &crew, agent("yuki", "j1"), "the outage");
    let second = row(&t, &home, agent("yuki", "j1"), "the invoice");
    marks(&t, &crew, &first, &yuki, Action::Stat, "yuki").unwrap();
    let why = refusal(marks(&t, &home, &second, &yuki, Action::Stat, "yuki"));
    assert!(
        why.contains("already has a stat task, \"the outage\""),
        "{why}"
    );
    let j2s = row(&t, &crew, agent("yuki", "j2"), "the backup");
    marks(&t, &crew, &j2s, &yuki, Action::Stat, "yuki").unwrap();
    t.append(&first, &crew, Some(yuki.clone()), TaskAct::cancelled(None))
        .unwrap();
    marks(&t, &home, &second, &yuki, Action::Stat, "yuki").unwrap();
}

/// **A pause leaves the row Claimed, says so in its notes, and lasts until
/// it moves**: what its next turn reads, and what puts it first after the
/// stat.
#[test]
fn a_pause_keeps_the_row_claimed_with_a_note_until_it_moves() {
    let t = Tasks::open(&scratch("marks-pause")).unwrap();
    let room = ConvId("crew".into());
    let j1 = agent("yuki", "j1");
    let id = row(&t, &room, j1.clone(), "the long build");
    let stat = row(&t, &room, j1.clone(), "the outage");
    t.append(&id, &room, Some(j1.clone()), TaskAct::Claimed)
        .unwrap();
    let paused = TaskAct::Paused {
        for_task: stat.clone(),
    };
    assert_eq!(paused.wakes(), Wakes::Nobody);
    t.append(&id, &room, None, paused).unwrap();
    let r = t.row(&id).unwrap().unwrap();
    assert_eq!(r.state, State::Claimed, "paused, not cancelled");
    assert_eq!(r.paused, Some(stat.clone()));
    let note = r.notes.last().expect("a note");
    assert_eq!(note.act, "paused");
    assert_eq!(note.text, format!("for the stat task {}", stat.0));
    // A note leaves it paused; its next move doesn't.
    t.append(
        &id,
        &room,
        Some(j1.clone()),
        TaskAct::Noted { text: "x".into() },
    )
    .unwrap();
    assert!(t.row(&id).unwrap().unwrap().paused.is_some());
    t.append(
        &id,
        &room,
        Some(j1.clone()),
        TaskAct::Closed {
            note: Some("Done.".into()),
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        },
    )
    .unwrap();
    assert_eq!(t.row(&id).unwrap().unwrap().paused, None);
}

/// **A hold** (#2256 PR 6; D6) leaves the row Claimed and wakes nobody,
/// says so in its notes, and lasts until the row moves: a note leaves it
/// held, and its close doesn't. On the wire it is `"held"`, a line an older
/// build skips, as it skips any act it doesn't know.
#[test]
fn a_hold_keeps_the_row_claimed_with_a_note_until_it_moves() {
    let t = Tasks::open(&scratch("marks-hold")).unwrap();
    let room = ConvId("crew".into());
    let j1 = agent("yuki", "j1");
    let id = row(&t, &room, j1.clone(), "the long build");
    t.append(&id, &room, Some(j1.clone()), TaskAct::Claimed)
        .unwrap();
    let held = TaskAct::Held {
        why: "paused".into(),
    };
    assert_eq!(held.wakes(), Wakes::Nobody);
    assert_eq!(held.state(), None);
    assert_eq!(
        serde_json::to_value(&held).unwrap(),
        serde_json::json!({"act": "held", "why": "paused"})
    );
    t.append(&id, &room, None, held).unwrap();
    let r = t.row(&id).unwrap().unwrap();
    assert_eq!(r.state, State::Claimed, "held, not cancelled");
    assert_eq!(r.held.as_deref(), Some("paused"));
    assert_eq!(r.paused, None, "not a pause for a stat");
    let note = r.notes.last().expect("a note");
    assert_eq!(
        (note.act, note.text.as_str()),
        ("held", "its agent was paused")
    );
    t.append(
        &id,
        &room,
        Some(j1.clone()),
        TaskAct::Noted { text: "x".into() },
    )
    .unwrap();
    assert!(t.row(&id).unwrap().unwrap().held.is_some());
    t.append(
        &id,
        &room,
        Some(j1.clone()),
        TaskAct::Closed {
            note: Some("Done.".into()),
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        },
    )
    .unwrap();
    assert_eq!(t.row(&id).unwrap().unwrap().held, None);
}

#[test]
fn agent_move_from_a_person_needs_no_extra_words() {
    let root = scratch("tap-note");
    let t = Tasks::open(&root).unwrap();
    let id = row(&t, &ConvId("crew".into()), agent("yuki", "j1"), "flyer");
    let read = || t.row(&id).unwrap().unwrap();
    t.move_to(
        &read(),
        &person("yuki"),
        agent("yuki", "j2"),
        " ",
        Default::default(),
        &crate::Humans::default(),
    )
    .unwrap();
    let moved = read();
    assert_eq!(moved.notes.len(), 1);
    assert!(moved.notes[0].text.ends_with('.'));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn agent_move_lowers_only_when_needed_and_rejects_the_old_turn() {
    let root = scratch("priority-move");
    let t = Tasks::open(&root).unwrap();
    let names = crate::Humans::default();
    let room = ConvId("crew".into());
    let owner = person("yuki");
    let a = agent("yuki", "j1");
    let b = agent("yuki", "j2");
    let c = agent("yuki", "j3");
    let id = row(&t, &room, a.clone(), "flyer");
    let stat = row(&t, &room, b.clone(), "oven");
    for task in [&id, &stat] {
        marks(&t, &room, task, &owner, Action::Stat, "yuki").unwrap();
    }
    let read = || t.row(&id).unwrap().unwrap();
    let start = read();
    assert!(t
        .move_to(&start, &a, c.clone(), " ", Default::default(), &names)
        .is_err());
    let stale = Tasks::open(&root)
        .unwrap()
        .working_on(id.clone(), start.handed_seq);
    t.move_to(&start, &a, c.clone(), "keep", Default::default(), &names)
        .unwrap();
    assert_eq!(read().mark, start.mark);
    t.move_to(
        &read(),
        &owner,
        b.clone(),
        "next",
        Default::default(),
        &names,
    )
    .unwrap();
    assert_eq!(mark_of(&t, &id).unwrap().level, Urgency::Urgent);
    assert!(read().notes.last().unwrap().text.contains("stat to urgent"));
    for i in 0..3 {
        let other = row(&t, &room, a.clone(), &format!("bake {i}"));
        marks(&t, &room, &other, &owner, Action::Urgent, "yuki").unwrap();
    }
    t.move_to(
        &read(),
        &owner,
        a.clone(),
        "back",
        Default::default(),
        &names,
    )
    .unwrap();
    assert_eq!(read().mark, None);
    assert!(read()
        .notes
        .last()
        .unwrap()
        .text
        .contains("urgent to normal"));
    assert!(t
        .move_to(&start, &owner, c, "too late", Default::default(), &names)
        .is_err());
    let close = || act_from("close", Some("finished".into()), None, vec![]).unwrap();
    assert!(stale
        .apply(&id, &room, &a, Action::Close, close(), None, None)
        .is_err());
    assert!(stale
        .append_if(&id, &room, Some(a), TaskAct::Claimed, |_| true)
        .unwrap()
        .is_none());
    assert_eq!(read().state, State::Open);
}

#[test]
fn agent_move_preserves_both_waits_and_history_across_restart() {
    let root = scratch("chain-move");
    let t = Tasks::open(&root).unwrap();
    let room = ConvId("crew".into());
    let owner = person("yuki");
    let a = agent("yuki", "j1");
    let b = agent("yuki", "j2");
    let next = |name: &str, after: Vec<TaskId>| {
        t.create(NewRow {
            conv: room.clone(),
            by: Some(owner.clone()),
            verb: Verb::Draft,
            to: a.clone(),
            pointer: Pointer::new(name).unwrap(),
            title: Some(name.into()),
            due: Some(DueDate::new("2026-12-24", None, "UTC").unwrap()),
            tags: vec!["sale".into()],
            after,
            ..Default::default()
        })
        .unwrap()
        .id
    };
    let first = next("plan", vec![]);
    let id = next("poster", vec![first.clone()]);
    let review = next("review", vec![id.clone()]);
    let close = || act_from("close", Some("done".into()), None, vec![]).unwrap();
    for act in [
        act_with_links(
            "close",
            Some("draft".into()),
            None,
            vec!["poster.md".into()],
            vec!["https://example.org/draft".into()],
        )
        .unwrap(),
        TaskAct::Reopened { note: None },
        TaskAct::Claimed,
        TaskAct::Noted {
            text: "branch prints".into(),
        },
        TaskAct::Waiting {
            on: HumanId("yuki".into()),
            what: "colour?".into(),
            since: 1,
        },
    ] {
        t.append(&id, &room, Some(a.clone()), act).unwrap();
    }
    let before = t.row(&id).unwrap().unwrap();
    let moved = t
        .move_to(
            &before,
            &owner,
            b.clone(),
            "use blue",
            Default::default(),
            &crate::Humans::default(),
        )
        .unwrap();
    let t = Tasks::open(&root).unwrap();
    let r = t.row(&id).unwrap().unwrap();
    assert_eq!(r.state, State::Open);
    assert!(r.waiting.is_none());
    assert_eq!(r.addressee, b);
    assert_eq!(r.title, before.title);
    assert_eq!(r.poster, before.poster);
    assert_eq!(r.origin, before.origin);
    assert_eq!(r.pointer, before.pointer);
    assert_eq!(r.verb, before.verb);
    assert_eq!(r.due, before.due);
    assert_eq!(r.produced, before.produced);
    assert_eq!(r.links, before.links);
    assert_eq!(r.tags, before.tags);
    assert_eq!(r.after, before.after);
    assert_eq!(r.notes.len(), before.notes.len() + 1);
    assert!(r.notes.starts_with(&before.notes));
    let line = r.notes.last().unwrap();
    assert_eq!(line.by, Some(owner));
    assert_eq!(line.at, moved.at);
    for word in ["➡️", "j1", "j2", "use blue"] {
        assert!(line.text.contains(word), "{line:?}");
    }
    let ready = || crate::wake::unhanded(&t.all().unwrap(), &t.rows().unwrap());
    assert_eq!(ready(), vec![first.clone()]);
    t.append(&first, &room, Some(a), close()).unwrap();
    assert_eq!(ready(), vec![id.clone()]);
    assert_eq!(
        crate::wake::wakes_for(&[moved], &t.rows().unwrap()).len(),
        1
    );
    t.append(&id, &room, Some(b), close()).unwrap();
    assert_eq!(ready(), vec![review]);
}

#[test]
fn agent_move_keeps_a_childs_instructions_with_its_person() {
    let root = scratch("move-child");
    let t = Tasks::open(&root).unwrap();
    let names = crate::Humans::default();
    let room = ConvId("crew".into());
    let owner = person("p1");
    let a = agent("p1", "j1");
    let parent = row(&t, &room, owner.clone(), "print");
    let id = t
        .create(NewRow {
            conv: room,
            by: Some(owner.clone()),
            verb: Verb::Draft,
            to: a,
            pointer: Pointer::new("draft").unwrap(),
            parent: Some(parent.clone()),
            notes: Some("print in blue".into()),
            ..Default::default()
        })
        .unwrap()
        .id;
    let read = || t.row(&id).unwrap().unwrap();
    assert!(t
        .move_to(
            &read(),
            &owner,
            agent("p2", "m3"),
            "print",
            MoveOptions {
                asked: true,
                ..Default::default()
            },
            &names
        )
        .is_err());
    t.move_to(
        &read(),
        &owner,
        agent("p1", "j2"),
        "print",
        Default::default(),
        &names,
    )
    .unwrap();
    assert_eq!(read().parent, Some(parent));
    assert_eq!(read().person_notes.as_deref(), Some("print in blue"));
}
