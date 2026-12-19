use super::*;
use crate::ids::{ConvId, InstanceKey};
use crate::test_support::HumansBuilder;
use std::collections::BTreeSet;

fn key(h: &str, a: &str) -> InstanceKey {
    InstanceKey::new(h, a)
}
fn agent(h: &str, a: &str) -> Party {
    Party::Agent {
        instance: key(h, a),
    }
}
fn person(h: &str) -> Party {
    Party::Human {
        human: HumanId(h.into()),
    }
}
fn ids(rows: &[Row]) -> BTreeSet<String> {
    rows.iter().map(|r| r.id.0.clone()).collect()
}

/// Yuki with j1 and j2, Sam with s1, and these rows:
/// - t1 in room R, for j1 (party);
/// - t2 in room R, j2 to j2 (R is a room j1 is in);
/// - t3 in room S, s1 to s1 (j1 is not in S);
/// - t4 in Yuki's one-to-one with j2, j2 to j2 (Yuki's own);
/// - t5 in Sam's one-to-one with s1, s1 to s1 (Sam's own);
/// - t6 in room S, the harness to Yuki (Yuki's row in a room j1 is not in);
/// - t7 in room S, s1 to s1 for Yuki (a row for Yuki).
fn store() -> (Tasks, crate::Humans, std::path::PathBuf) {
    let root = crate::test_support::scratch("read-gate");
    let names = HumansBuilder::new()
        .person("yuki")
        .agent("j1")
        .agent("j2")
        .person("sam")
        .agent("s1")
        .build();
    let seat = |h: &str, a: &str| names.seat_of(&key(h, a)).expect("a seat");
    let t = Tasks::open(&root).unwrap();
    let r = ConvId("room-r".into());
    let s = ConvId("room-s".into());
    let p = || Pointer::new("x").unwrap();
    t.create(NewRow {
        conv: r.clone(),
        by: Some(agent("yuki", "j2")),
        verb: Verb::Do,
        pointer: p(),
        to: agent("yuki", "j1"),
        ..Default::default()
    })
    .unwrap();
    t.create(NewRow {
        conv: r.clone(),
        by: Some(agent("yuki", "j2")),
        verb: Verb::Do,
        pointer: p(),
        to: agent("yuki", "j2"),
        ..Default::default()
    })
    .unwrap();
    t.create(NewRow {
        conv: s.clone(),
        by: Some(agent("sam", "s1")),
        verb: Verb::Do,
        pointer: p(),
        to: agent("sam", "s1"),
        ..Default::default()
    })
    .unwrap();
    t.create(NewRow {
        conv: seat("yuki", "j2").clone(),
        by: Some(agent("yuki", "j2")),
        verb: Verb::Do,
        pointer: p(),
        to: agent("yuki", "j2"),
        ..Default::default()
    })
    .unwrap();
    t.create(NewRow {
        conv: seat("sam", "s1").clone(),
        by: Some(agent("sam", "s1")),
        verb: Verb::Do,
        pointer: p(),
        to: agent("sam", "s1"),
        ..Default::default()
    })
    .unwrap();
    t.create(NewRow {
        conv: s.clone(),
        verb: Verb::Decide,
        pointer: p(),
        to: person("yuki"),
        ..Default::default()
    })
    .unwrap();
    t.create_checked(
        NewRow {
            conv: s.clone(),
            by: Some(agent("sam", "s1")),
            verb: Verb::Do,
            pointer: p(),
            to: agent("sam", "s1"),
            for_whom: Some(ForWhom::Person {
                human: HumanId("yuki".into()),
                unattended: false,
                call_when_done: false,
            }),
            ..Default::default()
        },
        |_| Ok(()),
    )
    .unwrap();
    (t, names, root)
}

/// **A row in an agent's one-to-one with its own person is that
/// person's; anything else is its room's.**
#[test]
fn a_row_in_a_persons_own_one_to_one_is_theirs() {
    let (t, names, _root) = store();
    let rows = t.rows_raw().unwrap();
    let of = |id: &str| rows.iter().find(|r| r.id.0 == id).unwrap().scope(&names);
    assert_eq!(
        of("t4"),
        Scope::Personal {
            human: HumanId("yuki".into())
        }
    );
    assert_eq!(
        of("t5"),
        Scope::Personal {
            human: HumanId("sam".into())
        }
    );
    assert_eq!(
        of("t1"),
        Scope::Room {
            conv: ConvId("room-r".into())
        }
    );
}

/// **An agent sees what `may_see` allows, and its own person's rows.**
#[test]
fn an_agent_sees_its_rooms_its_rows_and_its_persons() {
    let (t, names, _root) = store();
    let member_of: BTreeSet<ConvId> = [ConvId("room-r".into())].into();
    let v = t
        .view(&Viewer::Agent {
            key: &key("yuki", "j1"),
            member_of: &member_of,
            names: &names,
            here: None,
        })
        .unwrap();
    // The LLD's table (deploy, reviewing #1032): its rooms, its own rows
    // and its person's one-to-ones. Not t6 or t7, rows for Yuki in Sam's
    // room S, whose working notes are s1's.
    assert_eq!(ids(v.rows()), ["t1", "t2", "t4"].map(String::from).into());
}

/// **An envoy sees a direct chat's rows only there** (#971, option A;
/// Yuki, 2026-10-20): in a group, none raised in its one-to-one with its
/// person (t4) or in its person's with another of their agents (t8);
/// outside any chat, none either. In its own one-to-one, what was raised
/// there, and none of its person's other chats (Yuki, 2026-10-24:
/// "envoys shouldn't see my rows"). An ordinary agent is unchanged.
#[test]
fn an_envoy_sees_a_direct_chats_rows_only_there() {
    let (t, mut names, _root) = store();
    for i in names.instances.iter_mut().filter(|i| i.agent.0 == "j2") {
        i.kind = crate::AgentKind::Envoy;
    }
    let j1_seat = names.seat_of(&key("yuki", "j1")).expect("a seat");
    let j2_seat = names.seat_of(&key("yuki", "j2")).expect("a seat");
    t.create(NewRow {
        conv: j1_seat.clone(),
        by: Some(agent("yuki", "j1")),
        verb: Verb::Do,
        pointer: Pointer::new("x").unwrap(),
        to: agent("yuki", "j1"),
        ..Default::default()
    })
    .unwrap();
    let room_r = ConvId("room-r".into());
    let member_of: BTreeSet<ConvId> = [room_r.clone()].into();
    let seen = |k: &InstanceKey, here: Option<&ConvId>| {
        ids(t
            .view(&Viewer::Agent {
                key: k,
                member_of: &member_of,
                names: &names,
                here,
            })
            .unwrap()
            .rows())
    };
    let these = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<BTreeSet<_>>();
    let j2 = key("yuki", "j2");
    assert_eq!(seen(&j2, Some(&room_r)), these(&["t1", "t2"]), "in a group");
    assert_eq!(seen(&j2, None), these(&["t1", "t2"]), "outside any chat");
    assert_eq!(
        seen(&j2, Some(&j2_seat)),
        these(&["t1", "t2", "t4"]),
        "in its own one-to-one, what was raised there"
    );
    assert_eq!(
        seen(&key("yuki", "j1"), Some(&room_r)),
        these(&["t1", "t2", "t4", "t8"]),
        "an ordinary agent, as before"
    );
}

/// **An envoy sees none of its person's rows with other people** (Yuki,
/// 2026-10-24: "envoys shouldn't see my rows"): Yuki's item for Sam,
/// between the two of them, is shown to his envoy nowhere; his ordinary
/// agent sees it, as before.
#[test]
fn an_envoy_sees_none_of_its_persons_rows_with_other_people() {
    let (t, mut names, _root) = store();
    for i in names.instances.iter_mut().filter(|i| i.agent.0 == "j2") {
        i.kind = crate::AgentKind::Envoy;
    }
    let pair = ConvId::between(&HumanId("yuki".into()), &HumanId("sam".into()));
    let made = t
        .create(NewRow {
            conv: pair.clone(),
            by: Some(person("yuki")),
            verb: Verb::Do,
            pointer: Pointer::new("x").unwrap(),
            to: person("sam"),
            ..Default::default()
        })
        .unwrap();
    let member_of: BTreeSet<ConvId> = [ConvId("room-r".into())].into();
    let seen = |k: &InstanceKey, here: Option<&ConvId>| {
        ids(t
            .view(&Viewer::Agent {
                key: k,
                member_of: &member_of,
                names: &names,
                here,
            })
            .unwrap()
            .rows())
    };
    let j2_seat = names.seat_of(&key("yuki", "j2")).expect("a seat");
    for here in [None, Some(&j2_seat), Some(&pair)] {
        assert!(
            !seen(&key("yuki", "j2"), here).contains(&made.id.0),
            "the envoy, at {here:?}"
        );
    }
    assert!(
        seen(&key("yuki", "j1"), None).contains(&made.id.0),
        "an agent, as before"
    );
}

/// **An envoy sees a group's row only from a group in its `member_of`**
/// (#971 dedicated envoys; deploy's review of #1160, I3): one for it,
/// raised in a group it isn't for, isn't shown, though it is its own; an
/// agent's is, as before.
#[test]
fn an_envoy_sees_no_row_from_a_group_outside_its_member_of() {
    let (t, mut names, _root) = store();
    for i in names.instances.iter_mut().filter(|i| i.agent.0 == "j2") {
        i.kind = crate::AgentKind::Envoy;
    }
    let elsewhere = ConvId("room-x".into());
    for who in ["j1", "j2"] {
        t.create(NewRow {
            conv: elsewhere.clone(),
            by: Some(agent("yuki", "j1")),
            verb: Verb::Do,
            pointer: Pointer::new("x").unwrap(),
            to: agent("yuki", who),
            ..Default::default()
        })
        .unwrap();
    }
    let room_r = ConvId("room-r".into());
    let member_of: BTreeSet<ConvId> = [room_r.clone()].into();
    let from_elsewhere = |k: &InstanceKey| {
        t.view(&Viewer::Agent {
            key: k,
            member_of: &member_of,
            names: &names,
            here: Some(&room_r),
        })
        .unwrap()
        .rows()
        .iter()
        .filter(|r| r.origin == elsewhere)
        .count()
    };
    assert_eq!(from_elsewhere(&key("yuki", "j2")), 0, "an envoy");
    assert_eq!(from_elsewhere(&key("yuki", "j1")), 2, "an agent, as before");
}

/// **Where an envoy acts on a row** (#971, option A): from the row's own
/// chat, or between two groups; never from a direct chat on another
/// chat's row, nor on a direct chat's row from anywhere else.
#[test]
fn an_envoy_acts_on_a_row_from_its_chat_or_between_groups() {
    let (t, names, _root) = store();
    let rows = t.rows_raw().unwrap();
    let row = |id: &str| rows.iter().find(|r| r.id.0 == id).unwrap();
    let (r, s) = (ConvId("room-r".into()), ConvId("room-s".into()));
    let seat = names.seat_of(&key("yuki", "j2")).expect("a seat");
    let other_seat = names.seat_of(&key("yuki", "j1")).expect("a seat");
    for (id, here, may) in [
        ("t1", &r, true),
        ("t1", &s, true),
        ("t1", &seat, false),
        ("t4", &seat, true),
        ("t4", &r, false),
        ("t4", &other_seat, false),
    ] {
        assert_eq!(
            envoy_acts_on(row(id), here, &names),
            may,
            "{id} from {here:?}"
        );
    }
}

/// **A one-to-one's row is on no group's card** (#971, option A): a card
/// shows the rows touched in its chat, and nothing touches an envoy's
/// one-to-one row from a group, since `envoy_acts_on` refuses it there
/// (`an_envoy_acts_on_a_row_from_its_chat_or_between_groups` pins that).
/// This only reads the card as it stands, with the row never touched in
/// the group (#1140's review, M-e).
#[test]
fn an_envoys_one_to_one_row_is_on_no_groups_card() {
    let (t, mut names, _root) = store();
    for i in names.instances.iter_mut().filter(|i| i.agent.0 == "j2") {
        i.kind = crate::AgentKind::Envoy;
    }
    let room_r = ConvId("room-r".into());
    let persons = [HumanId("yuki".into())];
    let card = t
        .view(&Viewer::Room {
            conv: &room_r,
            persons: &persons,
            strangers: false,
            names: &names,
        })
        .unwrap();
    assert!(
        card.row(&TaskId("t4".into())).is_none(),
        "{:?}",
        ids(card.rows())
    );
}

/// **What a resident asks an envoy in their own direct chat with it stays
/// there** (#971, option A; the final review's I2): its person's
/// one-to-one lists their own chats with their agents, not another
/// person's direct chat with it.
#[test]
fn an_envoys_one_to_one_lists_no_one_elses_direct_chat_with_it() {
    let (t, mut names, _root) = store();
    for i in names.instances.iter_mut().filter(|i| i.agent.0 == "j2") {
        i.kind = crate::AgentKind::Envoy;
    }
    let with_sam = ConvId::direct("j2@x", "sam@x");
    t.create(NewRow {
        conv: with_sam.clone(),
        by: Some(agent("yuki", "j2")),
        verb: Verb::Do,
        pointer: Pointer::new("x").unwrap(),
        to: agent("yuki", "j2"),
        ..Default::default()
    })
    .unwrap();
    let seat = names.seat_of(&key("yuki", "j2")).expect("a seat");
    let member_of: BTreeSet<ConvId> = [ConvId("room-r".into()), with_sam.clone()].into();
    let sees_t8 = |here: &ConvId| {
        t.view(&Viewer::Agent {
            key: &key("yuki", "j2"),
            member_of: &member_of,
            names: &names,
            here: Some(here),
        })
        .unwrap()
        .row(&TaskId("t8".into()))
        .is_some()
    };
    assert!(!sees_t8(&seat), "not in its person's one-to-one");
    assert!(sees_t8(&with_sam), "in Sam's own");
}

/// **A person sees rows they or their agents are party to, and rows for them.**
#[test]
fn a_person_sees_what_they_and_their_agents_are_party_to() {
    let (t, _names, _root) = store();
    let yuki = HumanId("yuki".into());
    let v = t.view(&Viewer::Person { human: &yuki }).unwrap();
    assert_eq!(
        ids(v.rows()),
        ["t1", "t2", "t4", "t6", "t7"].map(String::from).into()
    );
    let sam = HumanId("sam".into());
    let v = t.view(&Viewer::Person { human: &sam }).unwrap();
    assert_eq!(ids(v.rows()), ["t3", "t5", "t7"].map(String::from).into());
}

/// **A room's card gets rows touched there that every person in it may
/// see; with a stranger there, only rows raised there.**
#[test]
fn a_room_sees_what_its_card_may_carry() {
    let (t, names, _root) = store();
    let s = ConvId("room-s".into());
    let both = [HumanId("yuki".into()), HumanId("sam".into())];
    let v = t
        .view(&Viewer::Room {
            conv: &s,
            persons: &both,
            strangers: false,
            names: &names,
        })
        .unwrap();
    assert_eq!(
        ids(v.rows()),
        ["t3", "t6", "t7"].map(String::from).into(),
        "raised in S"
    );
    let v = t
        .view(&Viewer::Room {
            conv: &s,
            persons: &both,
            strangers: true,
            names: &names,
        })
        .unwrap();
    assert_eq!(ids(v.rows()), ["t3", "t6", "t7"].map(String::from).into());
    let r = ConvId("room-r".into());
    let yuki = [HumanId("yuki".into())];
    let v = t
        .view(&Viewer::Room {
            conv: &r,
            persons: &yuki,
            strangers: false,
            names: &names,
        })
        .unwrap();
    assert_eq!(
        ids(v.rows()),
        ["t1", "t2"].map(String::from).into(),
        "only what was touched in R"
    );
}

/// **A room's card never carries a person's own row** (#1022, the final
/// review's I2): Yuki's row from his one-to-one with j2, moved in a chat
/// with someone else, is on no card but his own seat's.
#[test]
fn a_room_never_sees_a_persons_own_row() {
    let (t, names, _root) = store();
    let pair = ConvId::direct("j2@x", "mia@x");
    t.append(
        &TaskId("t4".into()),
        &pair,
        Some(agent("yuki", "j2")),
        TaskAct::Claimed,
    )
    .unwrap();
    for strangers in [false, true] {
        let v = t
            .view(&Viewer::Room {
                conv: &pair,
                persons: &[],
                strangers,
                names: &names,
            })
            .unwrap();
        assert!(
            v.row(&TaskId("t4".into())).is_none(),
            "strangers {strangers}"
        );
    }
    // With Yuki in the room, his row is shown where every person there
    // may see it (#688's rule), as a work ask of his agent's is in a group.
    let yuki = [HumanId("yuki".into())];
    let v = t
        .view(&Viewer::Room {
            conv: &pair,
            persons: &yuki,
            strangers: false,
            names: &names,
        })
        .unwrap();
    assert!(v.row(&TaskId("t4".into())).is_some(), "Yuki is there");
}

/// **A view carries its own rows' moves and nothing else**, and answers
/// what the old readers answered, within it.
#[test]
fn a_view_carries_only_its_own_rows_and_their_moves() {
    let (t, names, _root) = store();
    let none = BTreeSet::new();
    let v = t
        .view(&Viewer::Agent {
            key: &key("yuki", "j1"),
            member_of: &none,
            names: &names,
            here: None,
        })
        .unwrap();
    let seen = ids(v.rows());
    assert!(v.moves().iter().all(|m| seen.contains(&m.id.0)));
    assert_eq!(
        ids(&v.for_party(&agent("yuki", "j1"))),
        ["t1"].map(String::from).into()
    );
    // With no rooms known, t2 (j2's own in R) is not j1's to see.
    assert_eq!(
        ids(&v.posted_by(&agent("yuki", "j2"))),
        ["t1", "t4"].map(String::from).into()
    );
    assert_eq!(
        ids(&v.board_in(&ConvId("room-r".into()), &names)),
        ["t1"].map(String::from).into()
    );
    assert!(v.row(&TaskId("t3".into())).is_none());
}

/// **A sweep is everything, named; origins name rooms and nothing else.**
#[test]
fn a_sweep_is_everything_and_origins_only_name_rooms() {
    let (t, _names, _root) = store();
    let s = t.sweep(Sweep::Tick).unwrap();
    assert_eq!(s.rows.len(), 7);
    assert_eq!(s.all.len(), 7);
    let o = t.origins().unwrap();
    assert!(o.contains(&ConvId("room-r".into())) && o.contains(&ConvId("room-s".into())));
    assert_eq!(o.len(), 4, "R, S and the two one-to-ones");
}
