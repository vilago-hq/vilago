use super::*;
use crate::ids::ConvId;

fn j1() -> Party {
    Party::Agent {
        instance: crate::InstanceKey::new("yuki", "j1"),
    }
}

fn raise(tasks: &Tasks, raised: NewRow) -> Transition {
    tasks
        .create_checked(
            NewRow {
                conv: ConvId("crew".into()),
                by: Some(j1()),
                verb: Verb::Do,
                pointer: Pointer::new("docs/next.md").unwrap(),
                to: j1(),
                title: Some("the next thing".into()),
                ..raised
            },
            |_| Ok(()),
        )
        .unwrap()
}

#[test]
fn a_row_says_what_it_follows_and_which_row_it_was_raised_in() {
    let tasks = Tasks::open(&crate::test_support::scratch("raised-both")).unwrap();
    let made = raise(
        &tasks,
        NewRow {
            follows: vec![TaskId("t1".into()), TaskId("t2".into())],
            within: Some(TaskId("t3".into())),
            ..Default::default()
        },
    );
    let read = tasks
        .all()
        .unwrap()
        .into_iter()
        .find(|t| t.seq == made.seq)
        .unwrap();
    let TaskAct::Created {
        follows, within, ..
    } = read.act
    else {
        panic!("not a creation: {read:?}");
    };
    assert_eq!(follows, vec![TaskId("t1".into()), TaskId("t2".into())]);
    assert_eq!(within, Some(TaskId("t3".into())));
}

/// **Neither is written when empty**, so a row raised anywhere else is
/// the line it always was, and reads back the same.
#[test]
fn neither_is_written_when_empty() {
    let tasks = Tasks::open(&crate::test_support::scratch("raised-neither")).unwrap();
    let made = raise(&tasks, NewRow::default());
    let line = serde_json::to_string(&made).unwrap();
    assert!(
        !line.contains("follows") && !line.contains("within"),
        "{line}"
    );
    let back: Transition = serde_json::from_str(&line).unwrap();
    assert_eq!(back, made);
}
