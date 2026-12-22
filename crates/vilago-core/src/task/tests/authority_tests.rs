use super::*;
use crate::ids::{HumanId, InstanceKey};

fn row(addressee: Party, poster: Party) -> Row {
    Row {
        approval: None,
        notes: Vec::new(),
        title: None,
        produced: Vec::new(),
        conv: crate::ids::ConvId("crew1".into()),
        origin: crate::ids::ConvId("crew1".into()),
        id: TaskId("t1".into()),
        verb: Verb::Do,
        pointer: Pointer("#1".into()),
        state: State::Open,
        poster: Some(poster),
        for_whom: None,
        addressee,
        ask_note: None,
        outcome_note: None,
        last_moved: 1,
        moved_at: 1_700_000_000,
        opens: None,
        choices: None,
        dropped: false,
        kind: crate::task::RowKind::Agent,
        created_at: 0,
        due: None,
        later: None,
        person_notes: None,
        repeat: None,
        repeats: None,
        offers: Vec::new(),
        ended_by: None,
        ended_at: 0,
        handed_by: None,
        handed_at: 0,
        handed_seq: 0,
        stopped: None,
        waiting: None,
        answered: None,
        mark: None,
        paused: None,
        held: None,
        after: Vec::new(),
        parent: None,
        titled_by: None,
        raised_from: None,
        links: Vec::new(),
        produced_in: Default::default(),
        outputs: Vec::new(),
        tags: Vec::new(),
    }
}

fn agent(n: &str) -> Party {
    Party::Agent {
        instance: InstanceKey::new("yuki", n),
    }
}

/// **An approval row is moved by the harness alone** (#840, deploy's
/// review of #894, P1.2): neither its person nor the asking agent may act
/// on it through a row act, whichever act it is.
#[test]
fn nobody_acts_on_an_approval_row_not_even_its_own_parties() {
    let yuki = Party::Human {
        human: HumanId("yuki".into()),
    };
    let mut r = row(yuki.clone(), agent("j1"));
    r.approval = Some("installs:12".into());
    for act in [
        "claim", "close", "decide", "decline", "fail", "cancel", "reopen", "reassign",
    ] {
        for who in [yuki.clone(), agent("j1")] {
            let refused = authorize(&r, &who, act).unwrap_err();
            assert!(refused.contains("approval"), "{act} by {who:?}: {refused}");
        }
    }
    r.approval = None;
    assert!(
        authorize(&r, &yuki, "close").is_ok(),
        "a plain row is unchanged"
    );
}

/// **`approval` is additive** (#840): a `created` line without it reads
/// as `None`, and one with it writes the string as given.
#[test]
fn a_created_line_without_approval_reads_as_none_and_round_trips_with_it() {
    let old = r#"{"act":"created","verb":"find_out","pointer":"","to":{"party":"human","human":"ann"},"note":null}"#;
    let act: TaskAct = serde_json::from_str(old).unwrap();
    let TaskAct::Created { approval, .. } = &act else {
        panic!("not a created act: {act:?}");
    };
    assert_eq!(approval, &None);
    let mut with = act.clone();
    if let TaskAct::Created { approval, .. } = &mut with {
        *approval = Some("installs:12".into());
    }
    let line = serde_json::to_string(&with).unwrap();
    assert!(line.contains(r#""approval":"installs:12""#), "{line}");
    assert!(
        !serde_json::to_string(&act).unwrap().contains("approval"),
        "absent stays absent"
    );
}

#[test]
fn finishing_work_is_the_addressees_alone() {
    let r = row(agent("j1"), agent("j2"));
    assert!(authorize(&r, &agent("j1"), "close").is_ok());
    assert!(authorize(&r, &agent("j2"), "close").is_err());
}

#[test]
fn withdrawing_work_is_the_posters_alone() {
    let r = row(agent("j1"), agent("j2"));
    assert!(authorize(&r, &agent("j2"), "cancel").is_ok());
    assert!(authorize(&r, &agent("j1"), "cancel").is_err());
}

#[test]
fn a_human_poster_is_authorized_the_same_way() {
    // The board's taps come from people, so the human arm is the one the
    // card exercises -- and it was never reachable from the tool.
    let yuki = Party::Human {
        human: HumanId("yuki".into()),
    };
    let r = row(agent("j1"), yuki.clone());
    assert!(authorize(&r, &yuki, "cancel").is_ok());
    assert!(authorize(&r, &yuki, "close").is_err());
}

#[test]
fn an_invented_action_is_refused() {
    let r = row(agent("j1"), agent("j2"));
    assert!(authorize(&r, &agent("j1"), "delete").is_err());
}
