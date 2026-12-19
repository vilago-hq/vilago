use super::*;
use crate::ids::{ConvId, InstanceKey};
use std::collections::BTreeSet;

fn agent(a: &str) -> Party {
    Party::Agent {
        instance: InstanceKey::new("yuki", a),
    }
}

fn row_in(conv: &str, poster: Party, to: Party) -> Row {
    let t = Tasks::open(&scratch("vilagosee")).unwrap();
    t.create(NewRow {
        conv: ConvId(conv.into()),
        by: Some(poster),
        verb: Verb::Do,
        pointer: Pointer::new("src/x.rs").unwrap(),
        to,
        ..Default::default()
    })
    .unwrap();
    t.rows().unwrap().remove(0)
}

fn in_rooms(rooms: &[&str]) -> BTreeSet<ConvId> {
    rooms.iter().map(|r| ConvId((*r).into())).collect()
}

/// **A moved one-to-one is one chat under both its names** (#572): a row
/// raised there before the person's address moved is on its board, and
/// visible by the room to whoever is in it by its new name.
#[test]
fn a_moved_one_to_one_is_one_chat_under_both_names() {
    let mut names = crate::Humans::default();
    names.add_human("yuki", "Yuki", "yuki-old@x");
    names.add_instance(&crate::HumanId("yuki".into()), "j1", 1, "j1@x");
    names.humans[0].addresses.insert(0, "yuki-new@x".into());
    let before = ConvId::direct("j1@x", "yuki-old@x");
    let now = ConvId::direct("j1@x", "yuki-new@x");
    let t = Tasks::open(&scratch("vilago-moved-chat")).unwrap();
    let made = t
        .create(NewRow {
            conv: before.clone(),
            by: Some(agent("scout")),
            verb: Verb::Do,
            pointer: Pointer::new("docs/plan.md").unwrap(),
            to: agent("j1"),
            ..Default::default()
        })
        .unwrap();
    let elsewhere = t
        .create(NewRow {
            conv: ConvId("crew".into()),
            by: Some(agent("scout")),
            verb: Verb::Do,
            pointer: Pointer::new("docs/plan.md").unwrap(),
            to: agent("j1"),
            ..Default::default()
        })
        .unwrap();
    let ids: Vec<_> = t
        .board_in(&now, &names)
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(
        ids,
        std::slice::from_ref(&made.id),
        "the row from before the move, and no other room's"
    );
    let row = t.row(&made.id).unwrap().unwrap();
    let here: BTreeSet<ConvId> = [now].into_iter().collect();
    assert!(
        may_see(&row, &agent("j2"), &here, &names),
        "seen by the room, under its new name"
    );
    let other = t.row(&elsewhere.id).unwrap().unwrap();
    assert!(!may_see(&other, &agent("j2"), &here, &names));
}

/// **The hole this closes.** The store spans every conversation, so before
/// this a task id was enough to reach any row in it -- and every
/// `assign_task` reply hands an id out.
#[test]
fn a_stranger_to_the_room_and_the_row_sees_nothing() {
    let r = row_in("crew1", agent("scout"), agent("j1"));
    assert!(!may_see(
        &r,
        &agent("j2"),
        &in_rooms(&["crew2"]),
        &crate::Humans::default()
    ));
}

/// Both halves of "a party to it", because an agent has to be able to
/// finish work it was given in a room it is not in -- that is the whole
/// point of the store being separate from any one timeline.
#[test]
fn a_party_sees_it_wherever_it_lives() {
    let r = row_in("crew1", agent("scout"), agent("j1"));
    let nowhere = in_rooms(&[]);
    assert!(
        may_see(&r, &agent("j1"), &nowhere, &crate::Humans::default()),
        "the addressee"
    );
    assert!(
        may_see(&r, &agent("scout"), &nowhere, &crate::Humans::default()),
        "the poster"
    );
}

/// Being in the room is the other half: a member sees the room's board
/// whether or not any of it is theirs.
#[test]
fn a_member_of_the_room_sees_its_rows() {
    let r = row_in("crew1", agent("scout"), agent("j1"));
    assert!(may_see(
        &r,
        &agent("j2"),
        &in_rooms(&["crew1"]),
        &crate::Humans::default()
    ));
}

/// **`origin`, not `conv`.** A row worked somewhere else is still the
/// room's; reading the field that moves would make who can see a row
/// depend on who last touched it.
#[test]
fn membership_is_tested_against_the_room_the_row_belongs_to() {
    let mut r = row_in("crew1", agent("scout"), agent("j1"));
    r.conv = ConvId("somewhere-else".into());
    assert!(
        may_see(
            &r,
            &agent("j2"),
            &in_rooms(&["crew1"]),
            &crate::Humans::default()
        ),
        "a member of the row's own room still sees it"
    );
    assert!(
        !may_see(
            &r,
            &agent("j2"),
            &in_rooms(&["somewhere-else"]),
            &crate::Humans::default()
        ),
        "and being where it last moved is not membership of the row"
    );
}
