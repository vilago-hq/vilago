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
