use super::*;
use crate::ids::{ConvId, InstanceKey};

fn human(h: &str) -> HumanId {
    HumanId(h.into())
}
fn person(h: &str) -> Party {
    Party::Human { human: human(h) }
}
fn agent(h: &str, a: &str) -> Party {
    Party::Agent {
        instance: InstanceKey::new(h, a),
    }
}
/// Yuki's item "research SUVs", raised by j1 in his seat.
fn item(t: &Tasks) -> Row {
    made(t, NewRow::default(), person("yuki"))
}
fn made(t: &Tasks, raised: NewRow, to: Party) -> Row {
    let m = t
        .create_checked(
            NewRow {
                conv: ConvId("seat-j1".into()),
                by: Some(agent("yuki", "j1")),
                verb: Verb::FindOut,
                pointer: Pointer::new("suvs").unwrap(),
                to,
                title: Some("research SUVs".into()),
                for_whom: Some(ForWhom::Person {
                    human: human("yuki"),
                    unattended: false,
                    call_when_done: false,
                }),
                ..raised
            },
            |_| Ok(()),
        )
        .unwrap();
    t.row_raw(&m.id).unwrap().unwrap()
}
fn act(t: &Tasks, r: &Row, by: Party, act: TaskAct) -> Row {
    t.append(&r.id, &r.origin, Some(by), act).unwrap();
    t.row_raw(&r.id).unwrap().unwrap()
}

#[test]
fn an_offer_shows_until_answered() {
    let t = Tasks::open(&scratch("hand-offer")).unwrap();
    let r = item(&t);
    let offered = |note: &str| TaskAct::Offered {
        note: Some(note.into()),
    };
    let r = act(&t, &r, agent("yuki", "j2"), offered("compare three"));
    let r = act(
        &t,
        &r,
        agent("yuki", "j2"),
        offered("compare three, with costs"),
    );
    let r = act(&t, &r, agent("yuki", "j1"), offered("I can too"));
    let by: Vec<(&Party, Option<&str>)> = r
        .offers
        .iter()
        .map(|o| (&o.by, o.note.as_deref()))
        .collect();
    assert_eq!(
        by,
        vec![
            (&agent("yuki", "j2"), Some("compare three, with costs")),
            (&agent("yuki", "j1"), Some("I can too")),
        ],
        "one each, the newest"
    );
    let r = act(
        &t,
        &r,
        person("yuki"),
        TaskAct::OfferAnswered {
            of: agent("yuki", "j2"),
            yes: false,
        },
    );
    assert_eq!(r.offers.len(), 1);
    assert_eq!(r.offers[0].by, agent("yuki", "j1"));
    assert_eq!(r.state, State::Open, "an offer moves nothing");
}

#[test]
fn a_comment_is_a_note_on_its_row() {
    let t = Tasks::open(&scratch("hand-comment")).unwrap();
    let r = item(&t);
    let r = act(
        &t,
        &r,
        person("yuki"),
        TaskAct::Commented {
            text: "only three-row ones".into(),
        },
    );
    let last = r.notes.last().unwrap();
    assert_eq!(
        (last.act, last.text.as_str(), last.by.as_ref()),
        ("commented", "only three-row ones", Some(&person("yuki")))
    );
    assert_eq!(r.outcome_note, None, "a comment is no result");
    assert_eq!(r.state, State::Open);
    // **Built as a note** (#1070 polish): nothing writes a new comment.
    assert_eq!(
        act_from("comment", Some("and towing".into()), None, Vec::new()),
        Ok(TaskAct::Noted {
            text: "and towing".into()
        })
    );
    assert!(
        act_from("comment", None, None, Vec::new()).is_err(),
        "says something"
    );
}

#[test]
fn only_its_persons_own_agents_offer() {
    let t = Tasks::open(&scratch("hand-who-offers")).unwrap();
    let r = item(&t);
    assert!(authorize(&r, &agent("yuki", "j2"), "offer").is_ok());
    for who in [agent("mia", "m3"), person("yuki"), person("mia")] {
        assert!(authorize(&r, &who, "offer").is_err(), "{who:?}");
    }
    let work = made(&t, NewRow::default(), agent("yuki", "j1"));
    assert!(
        authorize(&work, &agent("yuki", "j2"), "offer").is_err(),
        "an agent's row"
    );
    let done = act(
        &t,
        &r,
        person("yuki"),
        act_from("close", None, None, Vec::new()).unwrap(),
    );
    assert!(
        authorize(&done, &agent("yuki", "j2"), "offer").is_err(),
        "an ended item"
    );
}

#[test]
fn the_person_answers_and_hands() {
    let t = Tasks::open(&scratch("hand-who-hands")).unwrap();
    let r = item(&t);
    for a in ["hand", "offer_answer"] {
        assert!(authorize(&r, &person("yuki"), a).is_ok(), "{a}");
        for who in [agent("yuki", "j2"), person("mia"), agent("mia", "m3")] {
            assert!(authorize(&r, &who, a).is_err(), "{a} by {who:?}");
        }
    }
}

#[test]
fn a_comment_is_either_side_of_the_link() {
    let t = Tasks::open(&scratch("hand-who-comments")).unwrap();
    let r = item(&t);
    for (who, ok) in [
        (person("yuki"), true),
        (agent("yuki", "j2"), true),
        (person("mia"), false),
        (agent("mia", "m3"), false),
    ] {
        assert_eq!(authorize(&r, &who, "comment").is_ok(), ok, "{who:?}");
    }
}

#[test]
fn a_child_names_its_parent_and_the_newest_is_found() {
    let t = Tasks::open(&scratch("hand-child")).unwrap();
    let r = item(&t);
    let child = |n: &str| {
        made(
            &t,
            NewRow {
                parent: Some(r.id.clone()),
                ..Default::default()
            },
            agent("yuki", n),
        )
    };
    let first = child("j2");
    let second = child("j3");
    assert_eq!(first.parent.as_ref(), Some(&r.id));
    let rows = t.rows().unwrap();
    assert_eq!(child_of(&rows, &r.id).map(|c| &c.id), Some(&second.id));
    assert_eq!(child_of(&rows, &second.id), None);
}

#[test]
fn the_new_acts_read_back() {
    for a in [
        TaskAct::Offered {
            note: Some("I could".into()),
        },
        TaskAct::OfferAnswered {
            of: agent("yuki", "j2"),
            yes: true,
        },
        TaskAct::Commented {
            text: "thanks".into(),
        },
    ] {
        let line = serde_json::to_string(&a).unwrap();
        assert_eq!(serde_json::from_str::<TaskAct>(&line).unwrap(), a, "{line}");
        assert_eq!(a.state(), None, "{line}: moves nothing");
    }
    let t = Tasks::open(&scratch("hand-serde")).unwrap();
    let r = item(&t);
    let c = made(
        &t,
        NewRow {
            parent: Some(r.id.clone()),
            ..Default::default()
        },
        agent("yuki", "j2"),
    );
    assert_eq!(c.parent, Some(r.id.clone()));
    assert_eq!(r.parent, None, "and none on a row without");
}

/// **Nothing a person writes wakes an agent** (#1071, LLD §1 Wakes): a
/// note, or a comment from an older card, is read when the task is
/// worked. Yuki's 10-13 "it should wake the agent" is now the child
/// reading its item's lines (LLD §6).
#[test]
fn a_comment_or_a_note_wakes_nobody() {
    let t = Tasks::open(&scratch("hand-wake")).unwrap();
    let it = item(&t);
    let child = made(
        &t,
        NewRow {
            parent: Some(it.id.clone()),
            ..Default::default()
        },
        agent("yuki", "j2"),
    );
    for said in [
        TaskAct::Commented { text: "x".into() },
        TaskAct::Noted { text: "x".into() },
    ] {
        for row in [&child, &it] {
            let tr = t
                .append(&row.id, &row.origin, Some(person("yuki")), said.clone())
                .unwrap();
            assert!(
                crate::wakes_for(&[tr], &t.rows().unwrap()).is_empty(),
                "{said:?} on {}",
                row.id.0
            );
        }
    }
}

/// The final review's I1 (#1071, LLD §6 and proposed 10): **a child
/// reads its item's lines and its person's notes on the item's
/// children** -- the one it is, and one that ended before a Not done
/// yet -- but not the old mirror's copies, nor another task's notes.
#[test]
fn a_child_reads_its_persons_notes_on_its_items_children() {
    let t = Tasks::open(&scratch("hand-kin-lines")).unwrap();
    let it = item(&t);
    let raised = || NewRow {
        parent: Some(it.id.clone()),
        ..Default::default()
    };
    let old = made(&t, raised(), agent("yuki", "j2"));
    let new = made(&t, raised(), agent("yuki", "j2"));
    let other = made(&t, NewRow::default(), agent("yuki", "j2"));
    for (row, said) in [
        (&it, "on the item"),
        (&old, "use the blue one"),
        (&new, "and the poles"),
        (&other, "another task"),
    ] {
        t.append(
            &row.id,
            &row.origin,
            Some(person("yuki")),
            TaskAct::Noted { text: said.into() },
        )
        .unwrap();
    }
    // What the old mirror copied onto a child.
    t.append(
        &old.id,
        &old.origin,
        Some(person("yuki")),
        TaskAct::Commented {
            text: "on the item".into(),
        },
    )
    .unwrap();
    let rows = t.rows().unwrap();
    let it = rows.iter().find(|r| r.id == it.id).unwrap();
    let said: Vec<&str> = it
        .lines_with_children(&rows, 20)
        .iter()
        .map(|n| n.text.as_str())
        .collect();
    assert_eq!(said, ["on the item", "use the blue one", "and the poles"]);
    assert_eq!(it.lines_with_children(&rows, 1).len(), 1, "the last one");
}

/// **Not done yet** (#1022 PR 7, mockup 3a): its person reopens their own
/// finished item, whoever raised it; never someone else's.
#[test]
fn a_person_reopens_their_own_finished_item() {
    let t = Tasks::open(&scratch("hand-not-yet")).unwrap();
    let r = item(&t);
    let done = act(
        &t,
        &r,
        agent("yuki", "j2"),
        act_from("close", None, None, Vec::new()).unwrap(),
    );
    assert!(
        authorize(&done, &person("yuki"), "reopen").is_ok(),
        "his own"
    );
    assert!(authorize(&done, &person("mia"), "reopen").is_err());
    let open = item(&t);
    assert!(
        authorize(&open, &person("yuki"), "reopen").is_err(),
        "not done yet is for a done one"
    );
}

/// Deploy's review of #1049 (I2): **a child carries who titled its
/// item**, so every reader quotes another side's words as theirs.
#[test]
fn a_child_carries_who_titled_its_item() {
    let t = Tasks::open(&scratch("hand-titler")).unwrap();
    let m3 = agent("mia", "m3");
    let theirs = t
        .create_checked(
            NewRow {
                conv: ConvId("trip".into()),
                by: Some(m3.clone()),
                verb: Verb::Do,
                pointer: Pointer::new("tent").unwrap(),
                to: person("yuki"),
                title: Some("bring the tent".into()),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
    let theirs = t.row_raw(&theirs.id).unwrap().unwrap();
    let names = crate::test_support::HumansBuilder::new()
        .person("yuki")
        .agent("j2")
        .account(2)
        .build();
    let c = hand_to(
        &t,
        &names,
        &theirs,
        &InstanceKey::new("yuki", "j2"),
        &human("yuki"),
        false,
    )
    .unwrap();
    let child = t.row_raw(&c.id).unwrap().unwrap();
    assert_eq!(child.titler(), Some(&m3), "the item's titler, not Yuki");
    assert_eq!(child.poster, Some(person("yuki")));
    let own = item(&t);
    assert_eq!(
        own.titler(),
        Some(&agent("yuki", "j1")),
        "a row's own poster"
    );
}

/// **An envoy works a handed item where it was raised** (#971, option A;
/// the final review's I1): a group's item in that group, without its
/// person's notes, which are theirs alone; an item from its one-to-one
/// with its person there, with them. Another direct chat's item, or one
/// between two people, isn't handed to it. An agent's child is in its
/// seat, as before.
#[test]
fn an_envoy_works_a_handed_item_where_it_was_raised() {
    let t = Tasks::open(&scratch("hand-envoy")).unwrap();
    let mut names = crate::test_support::HumansBuilder::new()
        .person("yuki")
        .agent("j1")
        .agent("j2")
        .build();
    for i in names.instances.iter_mut().filter(|i| i.agent.0 == "j2") {
        i.kind = crate::AgentKind::Envoy;
    }
    let seat = |a: &str| names.seat_of(&InstanceKey::new("yuki", a)).unwrap();
    let at = |conv: &ConvId| {
        let m = t
            .create_checked(
                NewRow {
                    conv: conv.clone(),
                    by: Some(agent("yuki", "j1")),
                    verb: Verb::Do,
                    pointer: Pointer::new("hut").unwrap(),
                    to: person("yuki"),
                    title: Some("book the hut".into()),
                    notes: Some("the door code is 4417".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        t.row_raw(&m.id).unwrap().unwrap()
    };
    let hand = |item: &Row, a: &str| {
        hand_to(
            &t,
            &names,
            item,
            &InstanceKey::new("yuki", a),
            &human("yuki"),
            false,
        )
        .map(|c| t.row_raw(&c.id).unwrap().unwrap())
    };
    let trip = ConvId("trip".into());
    let child = hand(&at(&trip), "j2").unwrap();
    assert_eq!(child.origin, trip, "in the group");
    assert_eq!(child.person_notes, None, "without Yuki's notes");
    let child = hand(&at(&seat("j2")), "j2").unwrap();
    assert_eq!(child.origin, seat("j2"));
    assert_eq!(child.person_notes.as_deref(), Some("the door code is 4417"));
    assert!(
        hand(&at(&seat("j1")), "j2").is_err(),
        "another direct chat's"
    );
    let between = ConvId::between(&human("yuki"), &human("sam"));
    assert!(hand(&at(&between), "j2").is_err(), "between two people");
    let child = hand(&at(&trip), "j1").unwrap();
    assert_eq!(child.origin, seat("j1"), "an agent, as before");
    assert_eq!(child.person_notes.as_deref(), Some("the door code is 4417"));
}

/// **Any group's item handed on while a visitor is there is worked in
/// that group** (#971 R3; Yuki, 2026-10-27): what its child closes with
/// goes onto the group's card, in front of them, so it is the group's
/// turn, without its person's notes, and still their request. With no
/// visitor there, and for an item from their own chat with the agent,
/// the child is in its seat, as before.
#[test]
fn a_groups_item_handed_on_with_a_visitor_there_is_worked_there() {
    let t = Tasks::open(&scratch("hand-visitor-there")).unwrap();
    let names = crate::test_support::HumansBuilder::new()
        .person("yuki")
        .agent("j1")
        .build();
    let seat = names.seat_of(&InstanceKey::new("yuki", "j1")).unwrap();
    let at = |conv: &ConvId| {
        let m = t
            .create_checked(
                NewRow {
                    conv: conv.clone(),
                    by: Some(agent("yuki", "j1")),
                    verb: Verb::Do,
                    pointer: Pointer::new("hut").unwrap(),
                    to: person("yuki"),
                    title: Some("book the hut".into()),
                    notes: Some("the door code is 4417".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        t.row_raw(&m.id).unwrap().unwrap()
    };
    let hand = |item: &Row, visitor_there: bool| {
        hand_to(
            &t,
            &names,
            item,
            &InstanceKey::new("yuki", "j1"),
            &human("yuki"),
            visitor_there,
        )
        .map(|c| t.row_raw(&c.id).unwrap().unwrap())
    };
    let trip = ConvId("trip".into());
    let child = hand(&at(&trip), true).unwrap();
    assert_eq!(child.origin, trip, "in the group");
    assert_eq!(child.person_notes, None, "without Yuki's notes");
    assert!(
        matches!(&child.for_whom, Some(ForWhom::Person { human: h, .. }) if *h == human("yuki")),
        "still Yuki's request: {:?}",
        child.for_whom
    );
    let child = hand(&at(&trip), false).unwrap();
    assert_eq!(child.origin, seat, "no visitor there: in its seat");
    assert_eq!(child.person_notes.as_deref(), Some("the door code is 4417"));
    let child = hand(&at(&seat), true).unwrap();
    assert_eq!(child.origin, seat, "his own chat's item stays there");
}

/// Deploy's review of #1049 (I1): **who reads what is said on an item**,
/// in words a turn is told.
#[test]
fn readers_say_who_reads_an_item() {
    let t = Tasks::open(&scratch("hand-readers")).unwrap();
    let names = crate::test_support::HumansBuilder::new()
        .person("yuki")
        .agent("j1")
        .account(1)
        .person("sam")
        .build();
    let seat = names.seat_of(&InstanceKey::new("yuki", "j1")).unwrap();
    let on = |conv: &ConvId, by: Party, to: Party| {
        let m = t
            .create_checked(
                NewRow {
                    conv: conv.clone(),
                    by: Some(by),
                    verb: Verb::Do,
                    pointer: Pointer::new("x").unwrap(),
                    to,
                    title: Some("x".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        readers(&t.row_raw(&m.id).unwrap().unwrap(), &names)
    };
    assert_eq!(on(&seat, agent("yuki", "j1"), person("yuki")), "only Yuki");
    assert_eq!(
        on(&ConvId("trip".into()), agent("yuki", "j1"), person("yuki")),
        "everyone in the chat it was raised in"
    );
    assert_eq!(
        on(
            &ConvId::between(&human("yuki"), &human("sam")),
            person("yuki"),
            person("sam")
        ),
        "Sam and Yuki"
    );
}

/// Deploy's review of #1049 (M-a): **a write that holds only while its
/// check does**, checked under the store's lock.
#[test]
fn append_if_writes_only_while_its_check_holds() {
    let t = Tasks::open(&scratch("hand-append-if")).unwrap();
    let r = item(&t);
    let no = t
        .append_if(
            &r.id,
            &r.origin,
            Some(person("yuki")),
            TaskAct::Claimed,
            |row| row.addressee == person("mia"),
        )
        .unwrap();
    assert!(no.is_none());
    assert_eq!(t.row_raw(&r.id).unwrap().unwrap().state, State::Open);
    let yes = t
        .append_if(
            &r.id,
            &r.origin,
            Some(person("yuki")),
            TaskAct::Claimed,
            |row| row.addressee == person("yuki"),
        )
        .unwrap();
    assert!(yes.is_some());
    assert_eq!(t.row_raw(&r.id).unwrap().unwrap().state, State::Claimed);
}

/// **A handle with a turn's own moves records every seq it writes**
/// (#1296, step 1), and a handle without them records nothing: the work
/// lane's watch tells the turn's own cancel from anybody else's this way.
#[test]
fn a_handle_with_own_moves_records_what_it_writes() {
    let root = scratch("own-moves");
    let own = crate::stop::Stop::new().own_moves();
    let mine = Tasks::open(&root).unwrap().with_own_moves(own.clone());
    let theirs = Tasks::open(&root).unwrap();
    let r = item(&theirs);
    let made = mine
        .append(&r.id, &r.origin, Some(person("yuki")), TaskAct::Claimed)
        .unwrap();
    let other = theirs
        .append(
            &r.id,
            &r.origin,
            Some(person("yuki")),
            TaskAct::cancelled(None),
        )
        .unwrap();
    assert!(own.is_own(made.seq), "its own append is recorded");
    assert!(!own.is_own(other.seq), "another handle's isn't");
    let iffed = mine
        .append_if(
            &r.id,
            &r.origin,
            None,
            TaskAct::Reopened { note: None },
            |_| true,
        )
        .unwrap()
        .unwrap();
    assert!(own.is_own(iffed.seq), "and append_if's");
    assert!(
        !own.is_own(r.last_moved),
        "the row's creation, by another handle, isn't"
    );
}
