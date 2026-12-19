use super::*;
use crate::ids::{ConvId, InstanceKey};

fn yuki() -> HumanId {
    HumanId("yuki".into())
}

fn agent(a: &str) -> Party {
    Party::Agent {
        instance: InstanceKey::new("yuki", a),
    }
}

/// A row j1 is working for Yuki, in his one-to-one with it.
fn working(tag: &str) -> (Tasks, ConvId, TaskId) {
    let t = Tasks::open(&crate::test_support::scratch(tag)).unwrap();
    let dm = ConvId::direct("j1@x", "yuki@x");
    let id = t
        .create_checked(
            NewRow {
                conv: dm.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("backend/Pricing.gs").unwrap(),
                to: agent("j1"),
                title: Some("update the confirmation email".into()),
                for_whom: Some(ForWhom::Person {
                    human: yuki(),
                    unattended: false,
                    call_when_done: false,
                }),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap()
        .id;
    t.append(&id, &dm, Some(agent("j1")), TaskAct::Claimed)
        .unwrap();
    (t, dm, id)
}

fn wait(what: &str) -> TaskAct {
    TaskAct::Waiting {
        on: yuki(),
        what: what.into(),
        since: 1_000,
    }
}

/// **A wait holds until its reply**: the row stays Claimed and wakes
/// nobody; a note leaves it waiting; the reply ends it and is kept as
/// what was answered, which waiting again clears. Read back from the
/// file each time, as a restart would.
#[test]
fn a_wait_holds_until_its_reply() {
    let (t, dm, id) = working("wait-reply");
    let w = t
        .append(&id, &dm, Some(agent("j1")), wait("the new wording"))
        .unwrap();
    let rows = t.rows().unwrap();
    assert!(crate::wakes_for(std::slice::from_ref(&w), &rows).is_empty());
    let r = t.row(&id).unwrap().unwrap();
    assert_eq!(r.state, State::Claimed);
    let held = r.waiting.clone().expect("not waiting");
    assert_eq!(
        (held.on.clone(), held.what.as_str(), held.since),
        (yuki(), "the new wording", 1_000)
    );
    assert_eq!(r.answered, None);
    t.append(
        &id,
        &dm,
        Some(Party::Human { human: yuki() }),
        TaskAct::Noted { text: "x".into() },
    )
    .unwrap();
    assert_eq!(t.row(&id).unwrap().unwrap().waiting, Some(held.clone()));
    t.append(&id, &dm, None, TaskAct::Replied { by: yuki() })
        .unwrap();
    let r = t.row(&id).unwrap().unwrap();
    assert_eq!((r.state, r.waiting.clone()), (State::Claimed, None));
    assert_eq!(r.answered, Some(held));
    t.append(&id, &dm, Some(agent("j1")), wait("the subject line too"))
        .unwrap();
    let r = t.row(&id).unwrap().unwrap();
    assert_eq!(r.answered, None, "a new wait clears the old answer");
    assert_eq!(
        r.waiting.map(|w| w.what),
        Some("the subject line too".into())
    );
}

/// **A move ends a wait as a reply does**: a cancel from its card, or a
/// close, leaves nothing waiting.
#[test]
fn a_move_ends_a_wait() {
    let (t, dm, id) = working("wait-move");
    t.append(&id, &dm, Some(agent("j1")), wait("the new wording"))
        .unwrap();
    t.append(
        &id,
        &dm,
        Some(Party::Human { human: yuki() }),
        TaskAct::cancelled(None),
    )
    .unwrap();
    let r = t.row(&id).unwrap().unwrap();
    assert_eq!((r.waiting, r.answered), (None, None));
}

/// **Only its addressee waits, and only in work it is doing**; no card
/// builds a wait or a reply.
#[test]
fn only_the_agent_working_it_may_wait() {
    let (t, dm, id) = working("wait-authorize");
    let row = t.row(&id).unwrap().unwrap();
    assert!(authorize(&row, &agent("j1"), "wait").is_ok());
    assert!(
        authorize(&row, &agent("j2"), "wait").is_err(),
        "another agent"
    );
    assert!(
        authorize(&row, &Party::Human { human: yuki() }, "wait").is_err(),
        "its person, from a card"
    );
    let open = t
        .create(NewRow {
            conv: dm.clone(),
            by: Some(agent("j1")),
            verb: Verb::Do,
            pointer: Pointer::new("y").unwrap(),
            to: agent("j1"),
            ..Default::default()
        })
        .unwrap()
        .id;
    let open = t.row(&open).unwrap().unwrap();
    assert!(
        authorize(&open, &agent("j1"), "wait").is_err(),
        "not started"
    );
    assert!(act_from("wait", Some("x".into()), None, Vec::new()).is_err());
    assert_eq!(wait("x").said(), "waiting");
    assert_eq!(TaskAct::Replied { by: yuki() }.said(), "replied");
    assert_eq!(wait("x").state(), None);
    assert_eq!(TaskAct::Replied { by: yuki() }.state(), None);
}
