use super::*;
use crate::ids::{ConvId, InstanceKey};

#[test]
fn a_rows_creation_time_is_kept_through_its_moves() {
    let j1 = Party::Agent {
        instance: InstanceKey::new("yuki", "j1"),
    };
    let id = TaskId("t1".into());
    let at = |seq: u64, at: u64, act: TaskAct| Transition {
        id: id.clone(),
        seq,
        at,
        conv: ConvId("room".into()),
        by: Some(j1.clone()),
        act,
    };
    let made = at(
        1,
        100,
        TaskAct::Created {
            follows: Vec::new(),
            within: None,
            approval: None,
            title: None,
            verb: Verb::Do,
            pointer: Pointer::new("x").unwrap(),
            to: j1.clone(),
            note: None,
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
    );
    let claimed = at(2, 200, TaskAct::Claimed);
    let r = Row::fold([&made, &claimed], &id).unwrap();
    assert_eq!((r.created_at, r.moved_at), (100, 200));
}
