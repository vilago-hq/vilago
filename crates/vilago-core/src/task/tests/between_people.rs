use super::*;
use crate::ids::{ConvId, InstanceKey};
use std::collections::BTreeSet;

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
fn names() -> crate::Humans {
    let mut n = crate::Humans::default();
    n.add_human("yuki", "Yuki", "yuki@x");
    n.add_human("sam", "Sam", "sam@x");
    n.add_human("mia", "Mia", "mia@x");
    n.add_instance(&human("yuki"), "j1", 1, "j1@x");
    n.add_instance(&human("sam"), "s1", 2, "s1@x");
    n.add_instance(&human("mia"), "m3", 3, "m3@x");
    n
}
/// A task `by` gives `to`, raised in `conv`.
fn given(t: &Tasks, conv: &ConvId, by: Party, to: Party) -> Row {
    let made = t
        .create_checked(
            NewRow {
                conv: conv.clone(),
                by: Some(by),
                verb: Verb::Do,
                pointer: Pointer::new("first-aid kit").unwrap(),
                to,
                title: Some("pack the first-aid kit".into()),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
    t.row_raw(&made.id).unwrap().unwrap()
}

#[test]
fn a_pair_rows_scope_is_read_from_its_origin() {
    let between = ConvId::between(&human("sam"), &human("yuki"));
    assert_eq!(
        between,
        ConvId::between(&human("yuki"), &human("sam")),
        "either order"
    );
    assert_eq!(between.0, "pair:sam|yuki");
    assert_eq!(between.people(), Some(("sam", "yuki")));
    assert_eq!(
        ConvId("d:a@x|b@x".into()).people(),
        None,
        "a one-to-one is no pair"
    );
    let t = Tasks::open(&scratch("pair-scope")).unwrap();
    let r = given(&t, &between, person("yuki"), person("sam"));
    assert_eq!(
        r.scope(&names()),
        Scope::Pair {
            a: human("sam"),
            b: human("yuki")
        }
    );
}

/// Review Focus 1.
#[test]
fn a_pair_row_is_seen_by_its_two_people_and_their_agents_only() {
    let t = Tasks::open(&scratch("pair-gate")).unwrap();
    let n = names();
    let r = given(
        &t,
        &ConvId::between(&human("yuki"), &human("sam")),
        agent("yuki", "j1"),
        person("sam"),
    );
    let every_room: BTreeSet<ConvId> = [ConvId("trip".into()), r.origin.clone()].into();
    let seen_by = |v: &Viewer| t.view(v).unwrap().row(&r.id).is_some();
    for (h, sees) in [("yuki", true), ("sam", true), ("mia", false)] {
        let h = human(h);
        assert_eq!(seen_by(&Viewer::Person { human: &h }), sees, "{h:?}");
    }
    for (key, sees) in [
        (InstanceKey::new("yuki", "j1"), true),
        (InstanceKey::new("sam", "s1"), true),
        (InstanceKey::new("mia", "m3"), false),
    ] {
        let v = Viewer::Agent {
            key: &key,
            member_of: &every_room,
            names: &n,
            here: None,
        };
        assert_eq!(seen_by(&v), sees, "{key:?}");
    }
    for room in [ConvId("trip".into()), r.origin.clone()] {
        let persons = [human("yuki"), human("sam")];
        let v = Viewer::Room {
            conv: &room,
            persons: &persons,
            strangers: false,
            names: &n,
        };
        assert!(!seen_by(&v), "on no card: {room:?}");
    }
    // An older build reads only the origin, which no chat is: m3 is in
    // every real room and still may not see it.
    let real_rooms: BTreeSet<ConvId> = [ConvId("trip".into())].into();
    assert!(!may_see(&r, &agent("mia", "m3"), &real_rooms, &n));
    assert!(!all_may_see(
        &r,
        &ConvId("trip".into()),
        &[human("yuki"), human("sam"), human("mia")],
        &n
    ));
}

#[test]
fn the_giver_withdraws_and_readdresses() {
    let t = Tasks::open(&scratch("pair-giver")).unwrap();
    let between = ConvId::between(&human("yuki"), &human("sam"));
    for by in [agent("yuki", "j1"), person("yuki")] {
        let r = given(&t, &between, by.clone(), person("sam"));
        assert_eq!(giver(&r), Some(human("yuki")), "{by:?}");
        for a in ["cancel", "reassign"] {
            assert!(
                authorize(&r, &person("yuki"), a).is_ok(),
                "yuki may {a}, given by {by:?}"
            );
            assert!(authorize(&r, &person("mia"), a).is_err(), "mia may not {a}");
        }
        // **The holder hands it on, but doesn't withdraw it** (#1072,
        // LLD §2).
        assert!(authorize(&r, &person("sam"), "reassign").is_ok());
        assert!(authorize(&r, &person("sam"), "cancel").is_err());
    }
    let own = given(
        &t,
        &ConvId("seat".into()),
        agent("yuki", "j1"),
        person("yuki"),
    );
    assert_eq!(giver(&own), None, "his own item is no gift");
    // **Nor a visitor's** (#971 PR 4b; review of PR 4b-2, I2): an envoy
    // of Yuki's put it on Sam's list because Ann asked, and Yuki gave
    // nothing.
    let theirs = t
        .create_checked(
            NewRow {
                conv: ConvId("family".into()),
                by: Some(agent("yuki", "e1")),
                verb: Verb::Do,
                pointer: Pointer::new("cake").unwrap(),
                to: person("sam"),
                title: Some("bring the cake".into()),
                for_whom: Some(ForWhom::Stranger {
                    visitor: Some(AskedBy {
                        key: "AAAA1111".into(),
                        name: "Ann".into(),
                    }),
                }),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
    let theirs = t.row_raw(&theirs.id).unwrap().unwrap();
    assert_eq!(giver(&theirs), None, "a visitor's");
    let work = given(
        &t,
        &ConvId("seat".into()),
        agent("yuki", "j1"),
        agent("yuki", "j1"),
    );
    assert_eq!(giver(&work), None, "nor an agent's work");
}

/// **Not for me is gone** (#1072): neither of a pair declines its row.
#[test]
fn not_for_me_is_nobodys() {
    let t = Tasks::open(&scratch("pair-decline")).unwrap();
    let r = given(
        &t,
        &ConvId::between(&human("yuki"), &human("sam")),
        person("yuki"),
        person("sam"),
    );
    assert!(authorize(&r, &person("sam"), "decline").is_err());
    assert!(authorize(&r, &person("yuki"), "decline").is_err());
}

/// The final review's I1: **a pair row is its parties' now** -- who gave
/// it and who has it -- not the two people its origin names.
#[test]
fn a_pair_row_asked_of_someone_else_is_theirs_not_the_first_ones() {
    let t = Tasks::open(&scratch("pair-moved")).unwrap();
    let n = names();
    let r = given(
        &t,
        &ConvId::between(&human("yuki"), &human("sam")),
        agent("yuki", "j1"),
        person("sam"),
    );
    t.append(
        &r.id,
        &r.origin,
        Some(person("yuki")),
        act_from("reassign", None, Some(person("mia")), Vec::new()).unwrap(),
    )
    .unwrap();
    let none: BTreeSet<ConvId> = BTreeSet::new();
    for (h, sees) in [("yuki", true), ("mia", true), ("sam", false)] {
        let h = human(h);
        let v = Viewer::Person { human: &h };
        assert_eq!(t.view(&v).unwrap().row(&r.id).is_some(), sees, "{h:?}");
    }
    for (key, sees) in [
        (InstanceKey::new("yuki", "j1"), true),
        (InstanceKey::new("mia", "m3"), true),
        (InstanceKey::new("sam", "s1"), false),
    ] {
        let v = Viewer::Agent {
            key: &key,
            member_of: &none,
            names: &n,
            here: None,
        };
        assert_eq!(t.view(&v).unwrap().row(&r.id).is_some(), sees, "{key:?}");
    }
}

/// The final review's I2: **a gift that's done is done**: its giver may
/// reopen it, and not withdraw it or hand it on.
#[test]
fn a_finished_gift_is_not_withdrawn_or_handed_on() {
    let t = Tasks::open(&scratch("pair-done")).unwrap();
    let between = ConvId::between(&human("yuki"), &human("sam"));
    let done = given(&t, &between, person("yuki"), person("sam"));
    t.append(
        &done.id,
        &between,
        Some(person("sam")),
        act_from("close", None, None, Vec::new()).unwrap(),
    )
    .unwrap();
    let done = t.row_raw(&done.id).unwrap().unwrap();
    assert!(authorize(&done, &person("yuki"), "cancel").is_err());
    assert!(authorize(&done, &person("yuki"), "reassign").is_err());
    assert!(authorize(&done, &person("yuki"), "reopen").is_ok());
    let no = given(&t, &between, person("yuki"), person("sam"));
    t.append(
        &no.id,
        &between,
        Some(person("sam")),
        act_from("decline", Some("no time".into()), None, Vec::new()).unwrap(),
    )
    .unwrap();
    let no = t.row_raw(&no.id).unwrap().unwrap();
    assert!(
        authorize(&no, &person("yuki"), "reassign").is_ok(),
        "ask someone else"
    );
    assert!(
        authorize(&no, &person("yuki"), "cancel").is_ok(),
        "withdraw"
    );
}

/// **An ended row stays ended** (#1529, B6): whoever may end or take a
/// live row may not once it has ended, however it ended -- the stale
/// card's tap, the double tap, the flow's close. Reopen is the way back,
/// and a note is still taken. A person's item handed back is still its
/// giver's to hand on or delete.
#[test]
fn an_ended_row_is_not_ended_again_or_brought_back() {
    let t = Tasks::open(&scratch("ended-stays-ended")).unwrap();
    let crew = ConvId("crew".into());
    let (yuki, j1) = (person("yuki"), agent("yuki", "j1"));
    // The control: live, each act is its party's.
    let live = given(&t, &crew, yuki.clone(), j1.clone());
    for act in ["claim", "close", "decide", "decline", "fail"] {
        assert!(authorize(&live, &j1, act).is_ok(), "{act} while live");
    }
    assert!(
        authorize(&live, &yuki, "reassign").is_err(),
        "a stale For tap"
    );
    for act in ["cancel", "move"] {
        assert!(authorize(&live, &yuki, act).is_ok(), "{act} while live");
    }
    for end in ["close", "decide", "fail", "decline", "cancel"] {
        let work = given(&t, &crew, yuki.clone(), j1.clone());
        let by = if end == "cancel" {
            yuki.clone()
        } else {
            j1.clone()
        };
        let ended = act_from(end, Some("why".into()), None, Vec::new()).unwrap();
        t.append(&work.id, &crew, Some(by), ended).unwrap();
        let over = t.row_raw(&work.id).unwrap().unwrap();
        assert!(over.state.is_terminal(), "{end}");
        for act in ["claim", "close", "decide", "decline", "fail"] {
            assert_eq!(
                authorize(&over, &j1, act).unwrap_err(),
                ALREADY_ENDED,
                "{act} after {end}"
            );
        }
        for act in ["cancel", "reassign"] {
            assert_eq!(
                authorize(&over, &yuki, act).unwrap_err(),
                ALREADY_ENDED,
                "{act} after {end}"
            );
        }
        assert!(
            authorize(&over, &yuki, "reopen").is_ok(),
            "reopen after {end}"
        );
        assert!(authorize(&over, &j1, "note").is_ok(), "note after {end}");
    }
    // Handed back: still its giver's, and nobody else's to end again.
    let between = ConvId::between(&human("yuki"), &human("sam"));
    let back = given(&t, &between, yuki.clone(), person("sam"));
    t.append(
        &back.id,
        &between,
        Some(person("sam")),
        act_from("decline", Some("no time".into()), None, Vec::new()).unwrap(),
    )
    .unwrap();
    let back = t.row_raw(&back.id).unwrap().unwrap();
    assert!(authorize(&back, &yuki, "cancel").is_ok(), "delete it");
    assert!(authorize(&back, &yuki, "reassign").is_ok(), "hand it on");
    for act in ["claim", "close", "fail"] {
        assert_eq!(
            authorize(&back, &person("sam"), act).unwrap_err(),
            ALREADY_ENDED,
            "{act} once handed back"
        );
    }
    // One Yuki's agent gave for him: his, on his card, and never the
    // agent's, as `task_act` never let it.
    let back = given(&t, &between, j1.clone(), person("sam"));
    t.append(
        &back.id,
        &between,
        Some(person("sam")),
        act_from("decline", Some("no time".into()), None, Vec::new()).unwrap(),
    )
    .unwrap();
    let back = t.row_raw(&back.id).unwrap().unwrap();
    assert!(authorize(&back, &yuki, "cancel").is_ok(), "Yuki deletes it");
    for act in ["cancel", "reassign"] {
        assert_eq!(
            authorize(&back, &j1, act).unwrap_err(),
            ALREADY_ENDED,
            "{act} by the agent that gave it"
        );
    }
}

/// **Another person's agent's work is reopened by its own person, or
/// asked again** (#689; #1530, S4): j1 asked Mia's m3 for Yuki, and
/// withdrew it. Neither j1 nor Yuki reopens it -- that would set m3 working
/// with Mia asked nothing -- and Mia may. A row that was Mia's own
/// request needs no yes, so j1 reopens that one as before.
#[test]
fn only_its_own_person_reopens_another_persons_agents_work() {
    let t = Tasks::open(&scratch("reopen-their-yes")).unwrap();
    let crew = ConvId("crew".into());
    let (j1, m3) = (agent("yuki", "j1"), agent("mia", "m3"));
    let reopened_after = |for_whom: &str| {
        let made = t
            .create_checked(
                NewRow {
                    conv: crew.clone(),
                    by: Some(j1.clone()),
                    verb: Verb::Do,
                    pointer: Pointer::new("poster").unwrap(),
                    to: m3.clone(),
                    title: Some("design the poster".into()),
                    for_whom: Some(ForWhom::Person {
                        human: human(for_whom),
                        unattended: false,
                        call_when_done: false,
                    }),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        t.append(
            &made.id,
            &crew,
            Some(j1.clone()),
            act_from("cancel", None, None, Vec::new()).unwrap(),
        )
        .unwrap();
        t.row_raw(&made.id).unwrap().unwrap()
    };
    let yukis = reopened_after("yuki");
    for who in [j1.clone(), person("yuki")] {
        let why = authorize_for(&yukis, &who, "reopen", &names()).unwrap_err();
        assert!(why.contains("ask again"), "{who:?}: {why}");
        assert!(why.contains("Mia"), "{who:?}: {why}");
    }
    // **Worded as Mia's yes is** (#1545's review): each ask, or a
    // standing yes for Yuki's, which starts a new ask at once.
    let home = scratch("reopen-standing");
    for who in [j1.clone(), person("yuki")] {
        let why = authorize_in(&home, &yukis, &who, "reopen", &names()).unwrap_err();
        assert!(
            why.contains("Mia says yes to each ask of it"),
            "{who:?}: {why}"
        );
        assert!(!why.contains("standing"), "{who:?}: {why}");
    }
    crate::workasks::Standing::open(&home)
        .set(
            &human("mia"),
            &human("yuki"),
            &crate::AgentId("m3".into()),
            true,
        )
        .unwrap();
    for who in [j1.clone(), person("yuki")] {
        let why = authorize_in(&home, &yukis, &who, "reopen", &names()).unwrap_err();
        assert!(
            why.contains("Mia has a standing yes for Yuki's asks of it")
                && why.contains("ask again, and it starts at once"),
            "{who:?}: {why}"
        );
        assert!(!why.contains("each ask"), "{who:?}: {why}");
    }
    assert!(authorize(&yukis, &person("mia"), "reopen").is_ok(), "Mia's");
    let mias = reopened_after("mia");
    assert!(
        authorize(&mias, &j1, "reopen").is_ok(),
        "her own request needs no yes"
    );
}

/// The final review: **a row raised for someone else's request is no
/// gift** of the raising agent's person. m3 raised it for Yuki, on Yuki's
/// request: Mia may not withdraw it or hand it on.
#[test]
fn a_row_for_someone_elses_request_is_no_gift() {
    let t = Tasks::open(&scratch("pair-for-whom")).unwrap();
    let made = t
        .create_checked(
            NewRow {
                conv: ConvId("crew".into()),
                by: Some(agent("mia", "m3")),
                verb: Verb::Decide,
                pointer: Pointer::new("trip").unwrap(),
                to: person("yuki"),
                title: Some("which day".into()),
                for_whom: Some(ForWhom::Person {
                    human: human("yuki"),
                    unattended: false,
                    call_when_done: false,
                }),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
    let r = t.row_raw(&made.id).unwrap().unwrap();
    assert_eq!(giver(&r), None);
    assert!(authorize(&r, &person("mia"), "cancel").is_err());
}

/// Deploy's review of #1047 (2): **a pair's row goes to people only** --
/// an agent's row there would be worked in a chat that isn't one.
#[test]
fn a_pair_row_goes_to_people_only() {
    let t = Tasks::open(&scratch("pair-to")).unwrap();
    let pair = given(
        &t,
        &ConvId::between(&human("yuki"), &human("sam")),
        person("yuki"),
        person("sam"),
    );
    assert!(may_go_to(&pair, &agent("yuki", "j1")).is_err());
    assert!(may_go_to(&pair, &person("mia")).is_ok());
    // **A person's item goes to people, in a room too** (#1072, LLD §1):
    // to an agent it is handed. An agent's row there goes anywhere.
    let room = given(&t, &ConvId("trip".into()), person("yuki"), person("sam"));
    assert!(may_go_to(&room, &agent("yuki", "j1")).is_err());
    let work = given(
        &t,
        &ConvId("trip".into()),
        person("yuki"),
        agent("sam", "s1"),
    );
    assert!(
        may_go_to(&work, &agent("yuki", "j1")).is_ok(),
        "a room's agent row goes anywhere"
    );
}

/// Deploy's review of #1047 (5): **handed back is heard**: its giver
/// hands it on or deletes it, and doesn't put it back.
#[test]
fn a_declined_gift_is_not_reopened() {
    let t = Tasks::open(&scratch("pair-no-reopen")).unwrap();
    let between = ConvId::between(&human("yuki"), &human("sam"));
    let r = given(&t, &between, agent("yuki", "j1"), person("sam"));
    t.append(
        &r.id,
        &between,
        Some(person("sam")),
        act_from("decline", Some("no time".into()), None, Vec::new()).unwrap(),
    )
    .unwrap();
    let r = t.row_raw(&r.id).unwrap().unwrap();
    assert!(
        authorize(&r, &person("yuki"), "reopen").is_err(),
        "the giver"
    );
    assert!(
        authorize(&r, &agent("yuki", "j1"), "reopen").is_err(),
        "its poster"
    );
}

/// #1088: **a refusal someone reads names a person by their name**, as
/// the card and the chat do -- and an agent as rooms show it. Without
/// names, `authorize` keeps the id.
#[test]
fn a_refusal_names_a_person_by_their_name() {
    let t = Tasks::open(&scratch("refusal-names")).unwrap();
    let trip = ConvId("trip".into());
    let yukis = given(&t, &trip, agent("yuki", "j1"), person("yuki"));
    let n = crate::test_support::HumansBuilder::new()
        .person("yuki")
        .agent("j1")
        .account(1)
        .person("mia")
        .build();
    assert_eq!(
        authorize_for(&yukis, &person("mia"), "close", &n).unwrap_err(),
        "This is for Yuki, not you -- only its addressee can close it"
    );
    assert_eq!(
        authorize_for(&yukis, &person("mia"), "comment", &n).unwrap_err(),
        "This is Yuki's: only they, or an agent of theirs, add a note to it"
    );
    assert_eq!(
        authorize(&yukis, &person("mia"), "close").unwrap_err(),
        "This is for yuki, not you -- only its addressee can close it"
    );
}

/// **The words of the new Tasks CX** (#1070 PR 2b, LLD §6): a refusal
/// never says "take it back", "withdraw", "not for me" or "comment".
#[test]
fn refusals_say_hand_on_delete_and_note() {
    let t = Tasks::open(&scratch("cx-words")).unwrap();
    let trip = ConvId("trip".into());
    let yukis = given(&t, &trip, agent("yuki", "j1"), person("yuki"));
    assert_eq!(
        authorize(&yukis, &person("mia"), "comment").unwrap_err(),
        "This is yuki's: only they, or an agent of theirs, add a note to it"
    );
    let between = ConvId::between(&human("yuki"), &human("sam"));
    let gift = given(&t, &between, agent("yuki", "j1"), person("sam"));
    t.append(
        &gift.id,
        &between,
        Some(person("sam")),
        act_from("decline", Some("no time".into()), None, Vec::new()).unwrap(),
    )
    .unwrap();
    let gift = t.row_raw(&gift.id).unwrap().unwrap();
    assert_eq!(
        authorize(&gift, &person("yuki"), "reopen").unwrap_err(),
        "This was handed back: hand it on, or delete it"
    );
    // An agent's row between two people (made before #1072 kept a
    // person's item from agents) goes to people, or back to its giver.
    let work = given(&t, &between, person("yuki"), agent("sam", "s1"));
    assert_eq!(
        may_go_to(&work, &agent("yuki", "j1")).unwrap_err(),
        "This is between two people: hand it to a person, or to yourself"
    );
}

/// **No refusal names a number** (Yuki, 10-16: "the numbers aren't
/// helpful"): the card draws a refusal on the row it is about, and a
/// person never reads a task's id. An agent reads the same words, as the
/// answer to the call that named the task.
#[test]
fn no_refusal_names_a_number() {
    // Every action authorize's match names (#1597): all but `task_act`'s
    // stop and wait, whose refusals need a turn's own row.
    let acts: Vec<&str> = Action::ALL
        .into_iter()
        .filter(|a| !matches!(a, Action::Stop | Action::Wait))
        .map(Action::as_str)
        .collect();
    let t = Tasks::open(&scratch("no-numbers")).unwrap();
    let trip = ConvId("trip".into());
    let between = ConvId::between(&human("yuki"), &human("sam"));
    let yukis = given(&t, &trip, person("yuki"), person("yuki"));
    let work = given(&t, &trip, person("yuki"), agent("sam", "s1"));
    let gift = given(&t, &between, agent("yuki", "j1"), person("sam"));
    t.append(
        &gift.id,
        &between,
        Some(person("sam")),
        act_from("decline", Some("no time".into()), None, Vec::new()).unwrap(),
    )
    .unwrap();
    let done = given(&t, &trip, person("yuki"), person("mia"));
    t.append(
        &done.id,
        &trip,
        Some(person("mia")),
        act_from("close", None, None, Vec::new()).unwrap(),
    )
    .unwrap();
    let asked = t
        .create_checked(
            NewRow {
                conv: trip.clone(),
                by: Some(agent("yuki", "j1")),
                verb: Verb::Do,
                pointer: Pointer::new("poster").unwrap(),
                to: agent("mia", "m3"),
                title: Some("design the poster".into()),
                asked: true,
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
    let mut request = yukis.clone();
    request.approval = Some("installs:1".into());
    let mut rows: Vec<Row> = [&yukis, &work, &gift, &done]
        .iter()
        .map(|r| t.row_raw(&r.id).unwrap().unwrap())
        .collect();
    rows.push(t.row_raw(&asked.id).unwrap().unwrap());
    rows.push(request);
    let who = [
        person("yuki"),
        person("mia"),
        person("sam"),
        agent("yuki", "j1"),
        agent("sam", "s1"),
        agent("mia", "m3"),
    ];
    let mut refused = 0;
    for r in &rows {
        for act in acts.iter().copied() {
            for p in &who {
                if let Err(e) = authorize(r, p, act) {
                    refused += 1;
                    assert!(
                        !e.contains('#') && e.starts_with(char::is_uppercase),
                        "{act} by {p:?} on {:?}: {e}",
                        r.state
                    );
                }
            }
        }
    }
    assert!(refused > 100, "only {refused} refusals were tried");
    assert_eq!(
        may_go_to(&rows[0], &agent("yuki", "j1")).unwrap_err(),
        "This is a person's task: give it to a person, or hand it to one of your agents"
    );
}

/// **Nor does handing one on, or giving it back** (Yuki, 10-16): the card
/// draws these on the row too.
#[test]
fn handing_on_and_giving_back_name_no_number() {
    let t = Tasks::open(&scratch("no-numbers-hand")).unwrap();
    let n = names();
    let j1 = InstanceKey::new("yuki", "j1");
    let seat = n.seat_of(&j1).unwrap();
    let item = given(&t, &seat, person("yuki"), person("yuki"));
    let said = |r: anyhow::Result<Transition>| format!("{:#}", r.unwrap_err());
    assert_eq!(
        said(hand_to(
            &t,
            &n,
            &item,
            &InstanceKey::new("mia", "m3"),
            &human("mia"),
            false
        )),
        "This isn't your item to hand on"
    );
    let mut ghost = item.clone();
    ghost.id = TaskId("t999".into());
    assert_eq!(
        said(hand_to(&t, &n, &ghost, &j1, &human("yuki"), false)),
        "There is no such task"
    );
    let child = hand_to(&t, &n, &item, &j1, &human("yuki"), false).unwrap();
    assert_eq!(
        said(hand_to(&t, &n, &item, &j1, &human("yuki"), false)),
        "This is with j1 already"
    );
    let rows = t.rows().unwrap();
    let find = |id: &TaskId| rows.iter().find(|r| &r.id == id).unwrap().clone();
    // Tapped on the agent's row, which isn't an item: its item.
    assert_eq!(
        give_back(&rows, &find(&child.id), &human("mia")).unwrap_err(),
        "Its item isn't yours to give back"
    );
    t.append(
        &item.id,
        &item.origin,
        Some(person("yuki")),
        act_from("delete", None, None, Vec::new()).unwrap(),
    )
    .unwrap();
    let gone = t.row_raw(&item.id).unwrap().unwrap();
    assert_eq!(
        said(hand_to(&t, &n, &gone, &j1, &human("yuki"), false)),
        "This is already over"
    );
}

/// **A personal item handed to a person stops being personal** (build's
/// review, LLD §1): seen as a pair's row is -- by its parties and their
/// agents, on their own cards, never on a room's -- and its readers are
/// both.
#[test]
fn a_personal_item_handed_to_a_person_is_seen_as_a_pairs_is() {
    let t = Tasks::open(&scratch("given-scope")).unwrap();
    let n = names();
    let seat = n.seat_of(&InstanceKey::new("yuki", "j1")).unwrap();
    let r = given(&t, &seat, person("yuki"), person("yuki"));
    assert_eq!(
        r.scope(&n),
        Scope::Personal {
            human: human("yuki")
        }
    );
    t.append(
        &r.id,
        &r.origin,
        Some(person("yuki")),
        TaskAct::reassigned(person("mia")),
    )
    .unwrap();
    let r = t.row_raw(&r.id).unwrap().unwrap();
    assert_eq!(
        r.scope(&n),
        Scope::Given {
            people: vec![human("mia"), human("yuki")]
        }
    );
    assert_eq!(readers(&r, &n), "Mia and Yuki");
    let every_room: BTreeSet<ConvId> = [ConvId("trip".into()), seat.clone()].into();
    let seen_by = |v: &Viewer| t.view(v).unwrap().row(&r.id).is_some();
    for (h, sees) in [("yuki", true), ("mia", true), ("sam", false)] {
        let h = human(h);
        assert_eq!(seen_by(&Viewer::Person { human: &h }), sees, "{h:?}");
    }
    for (key, sees) in [
        (InstanceKey::new("yuki", "j1"), true),
        (InstanceKey::new("mia", "m3"), true),
        (InstanceKey::new("sam", "s1"), false),
    ] {
        let v = Viewer::Agent {
            key: &key,
            member_of: &every_room,
            names: &n,
            here: None,
        };
        assert_eq!(seen_by(&v), sees, "{key:?}");
    }
    let yuki_only = [human("yuki")];
    let v = Viewer::Room {
        conv: &seat,
        persons: &yuki_only,
        strangers: false,
        names: &n,
    };
    assert!(!seen_by(&v), "on no room's card, Yuki's own included");
}

/// Its own person alone on it: personal, as before.
#[test]
fn a_seat_row_with_its_person_alone_stays_personal() {
    let t = Tasks::open(&scratch("given-scope-own")).unwrap();
    let n = names();
    let seat = n.seat_of(&InstanceKey::new("yuki", "j1")).unwrap();
    for (by, to) in [
        (person("yuki"), person("yuki")),
        (person("yuki"), agent("yuki", "j1")),
    ] {
        let r = given(&t, &seat, by, to.clone());
        assert_eq!(
            r.scope(&n),
            Scope::Personal {
                human: human("yuki")
            },
            "{to:?}"
        );
    }
}

/// **Work asked of another person's agent in a seat** is on both sides
/// now (LLD §1): Mia's agents see it, a room's card never does.
#[test]
fn work_asked_of_another_persons_agent_in_a_seat_is_on_both_sides() {
    let t = Tasks::open(&scratch("given-scope-asked")).unwrap();
    let n = names();
    let seat = n.seat_of(&InstanceKey::new("yuki", "j1")).unwrap();
    let r = given(&t, &seat, agent("yuki", "j1"), agent("mia", "m3"));
    assert_eq!(
        r.scope(&n),
        Scope::Given {
            people: vec![human("mia"), human("yuki")]
        }
    );
}

/// **Who adds a note** (#1071, LLD §1 and proposed 2).
#[test]
fn a_note_is_added_by_the_people_on_it_and_their_agents() {
    let t = Tasks::open(&scratch("note-who")).unwrap();
    let gift = given(
        &t,
        &ConvId::between(&human("yuki"), &human("mia")),
        person("yuki"),
        person("mia"),
    );
    for (who, may) in [
        (person("mia"), true),
        (agent("mia", "m3"), true),
        (person("yuki"), true),
        (agent("yuki", "j1"), true),
        (person("sam"), false),
        (agent("sam", "s1"), false),
    ] {
        assert_eq!(authorize(&gift, &who, "note").is_ok(), may, "{who:?}");
    }
    // An agent's row: its addressee, its poster, and the person it's for.
    let work = given(
        &t,
        &ConvId("trip".into()),
        agent("sam", "s1"),
        agent("yuki", "j1"),
    );
    for (who, may) in [
        (agent("yuki", "j1"), true),
        (agent("sam", "s1"), true),
        (person("mia"), false),
        (agent("mia", "m3"), false),
    ] {
        assert_eq!(authorize(&work, &who, "note").is_ok(), may, "{who:?}");
    }
    // Done, it still takes notes.
    t.append(
        &gift.id,
        &gift.origin,
        Some(person("mia")),
        act_from("close", None, None, Vec::new()).unwrap(),
    )
    .unwrap();
    let done = t.row_raw(&gift.id).unwrap().unwrap();
    assert!(authorize(&done, &person("yuki"), "note").is_ok());
}

/// **Who retitles** (#1070, LLD proposed 14): the holder or the giver,
/// on a live person's item -- the people, never an agent.
#[test]
fn a_title_is_edited_by_its_holder_or_its_giver() {
    let t = Tasks::open(&scratch("title-who")).unwrap();
    let gift = given(
        &t,
        &ConvId::between(&human("yuki"), &human("mia")),
        person("yuki"),
        person("mia"),
    );
    for (who, may) in [
        (person("mia"), true),
        (person("yuki"), true),
        (agent("mia", "m3"), false),
        (agent("yuki", "j1"), false),
        (person("sam"), false),
    ] {
        assert_eq!(authorize(&gift, &who, "title").is_ok(), may, "{who:?}");
    }
    let work = given(
        &t,
        &ConvId("trip".into()),
        person("yuki"),
        agent("yuki", "j1"),
    );
    assert!(
        authorize(&work, &person("yuki"), "title").is_err(),
        "an agent's task"
    );
    t.append(
        &gift.id,
        &gift.origin,
        Some(person("mia")),
        act_from("close", None, None, Vec::new()).unwrap(),
    )
    .unwrap();
    let done = t.row_raw(&gift.id).unwrap().unwrap();
    assert!(
        authorize(&done, &person("mia"), "title").is_err(),
        "once over"
    );
}

/// **The holder hands on** (#1072, LLD §2), never to an agent: that's
/// handing it to one of theirs.
#[test]
fn the_holder_hands_on_but_never_to_an_agent() {
    let t = Tasks::open(&scratch("holder-hands")).unwrap();
    let gift = given(
        &t,
        &ConvId::between(&human("yuki"), &human("mia")),
        person("yuki"),
        person("mia"),
    );
    assert!(
        authorize(&gift, &person("mia"), "reassign").is_ok(),
        "the holder"
    );
    assert!(
        authorize(&gift, &person("yuki"), "reassign").is_ok(),
        "the giver"
    );
    assert!(authorize(&gift, &person("sam"), "reassign").is_err());
    assert!(may_go_to(&gift, &person("sam")).is_ok());
    assert!(
        may_go_to(&gift, &agent("mia", "m3")).is_err(),
        "hand it to one, instead"
    );
    let own = given(&t, &ConvId("trip".into()), person("yuki"), person("yuki"));
    assert!(
        may_go_to(&own, &agent("yuki", "j1")).is_err(),
        "a person's item, anywhere"
    );
}

/// **An agent's own person withdraws or reopens its task** (#1070, LLD
/// proposed 9); nobody else who isn't its poster.
#[test]
fn an_agents_own_person_withdraws_and_reopens_its_task() {
    let t = Tasks::open(&scratch("own-agent")).unwrap();
    let work = given(
        &t,
        &ConvId("trip".into()),
        agent("sam", "s1"),
        agent("yuki", "j1"),
    );
    for a in ["cancel", "reopen"] {
        assert!(authorize(&work, &person("yuki"), a).is_ok(), "yuki {a}");
        assert!(authorize(&work, &person("mia"), a).is_err(), "mia {a}");
    }
    assert!(
        authorize(&work, &agent("sam", "s1"), "cancel").is_ok(),
        "its poster withdraws it"
    );
    // **But asks again rather than reopen it** (#1530, S4): that would
    // set j1 working with Yuki asked nothing.
    assert!(
        authorize(&work, &agent("sam", "s1"), "reopen").is_err(),
        "its poster reopens it"
    );
}

/// **A person's item is handed on, never declined** (#1072, LLD §1;
/// issues' PR 5, after PR 1's ruling 1): For or Delete. An agent's own
/// work still hands back.
#[test]
fn a_persons_item_is_never_declined() {
    let t = Tasks::open(&scratch("decline-gone")).unwrap();
    let gift = given(
        &t,
        &ConvId::between(&human("yuki"), &human("mia")),
        person("yuki"),
        person("mia"),
    );
    let why = authorize(&gift, &person("mia"), "decline").unwrap_err();
    assert!(why.contains("For"), "{why}");
    let work = given(
        &t,
        &ConvId("trip".into()),
        agent("sam", "s1"),
        agent("yuki", "j1"),
    );
    assert!(authorize(&work, &agent("yuki", "j1"), "decline").is_ok());
}

/// **A deleted gift handed on is live for its new holder** (deploy's
/// review of #1082, I1): Mia deletes Yuki's gift, Yuki gives it to Sam
/// with For, and it is Sam's to do -- not deleted and open at once.
#[test]
fn a_deleted_gift_handed_on_is_live_for_its_new_holder() {
    let t = Tasks::open(&scratch("deleted-gift-on")).unwrap();
    let trip = ConvId("trip".into());
    let gift = given(&t, &trip, person("yuki"), person("mia"));
    t.append(
        &gift.id,
        &trip,
        Some(person("mia")),
        act_from("delete", None, None, Vec::new()).unwrap(),
    )
    .unwrap();
    let gone = t.row_raw(&gift.id).unwrap().unwrap();
    assert!(gone.dropped);
    authorize(&gone, &person("yuki"), "reassign").unwrap();
    t.append(
        &gift.id,
        &trip,
        Some(person("yuki")),
        act_from("reassign", None, Some(person("sam")), Vec::new()).unwrap(),
    )
    .unwrap();
    let on = t.row_raw(&gift.id).unwrap().unwrap();
    assert_eq!(
        (on.state, on.dropped, &on.addressee),
        (State::Open, false, &person("sam"))
    );
    assert!(
        authorize(&on, &person("sam"), "close").is_ok(),
        "Sam's to do"
    );
}

/// **Ruling 4: a note waits for no yes.**
#[test]
fn a_note_is_added_while_a_row_waits_for_a_yes() {
    let t = Tasks::open(&scratch("note-asked")).unwrap();
    let made = t
        .create_checked(
            NewRow {
                conv: ConvId("trip".into()),
                by: Some(agent("yuki", "j1")),
                verb: Verb::Do,
                pointer: Pointer::new("poster").unwrap(),
                to: agent("mia", "m3"),
                title: Some("design the poster".into()),
                asked: true,
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
    let r = t.row_raw(&made.id).unwrap().unwrap();
    assert_eq!(r.state, State::Asked);
    assert!(authorize(&r, &agent("yuki", "j1"), "note").is_ok());
    assert!(
        authorize(&r, &agent("yuki", "j1"), "close").is_err(),
        "nothing else"
    );
}

/// **A child of an envoy's item is nobody's** (#971 M5; deploy's review
/// of #1224, R1): Yuki handing on an item his envoy posted, or one that is
/// nobody's already, doesn't make it his request. His own item's child
/// is his, as before.
#[test]
fn a_child_of_an_envoys_item_is_nobodys() {
    let t = Tasks::open(&scratch("envoy-child")).unwrap();
    let mut n = names();
    n.add_instance(&human("yuki"), "e1", 9, "e1@x");
    let e1 = InstanceKey::new("yuki", "e1");
    n.set_instance_kind(&e1, crate::AgentKind::Envoy);
    let room = ConvId("trip".into());
    let yukis = ForWhom::Person {
        human: human("yuki"),
        unattended: false,
        call_when_done: false,
    };
    let item = |by: Party, whose: ForWhom| {
        let made = t
            .create_checked(
                NewRow {
                    conv: room.clone(),
                    by: Some(by),
                    verb: Verb::Do,
                    pointer: Pointer::new("receipts").unwrap(),
                    to: person("yuki"),
                    title: Some("find the receipts".into()),
                    for_whom: Some(whose),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        t.row_raw(&made.id).unwrap().unwrap()
    };
    for (what, it, want) in [
        (
            "an envoy's",
            item(
                Party::Agent {
                    instance: e1.clone(),
                },
                yukis.clone(),
            ),
            ForWhom::System,
        ),
        (
            "nobody's",
            item(person("yuki"), ForWhom::System),
            ForWhom::System,
        ),
        (
            "Yuki's own",
            item(person("yuki"), yukis.clone()),
            yukis.clone(),
        ),
    ] {
        let child = hand_to(
            &t,
            &n,
            &it,
            &InstanceKey::new("yuki", "j1"),
            &human("yuki"),
            false,
        )
        .unwrap();
        let child = t.row_raw(&child.id).unwrap().unwrap();
        assert_eq!(child.for_whom, Some(want), "{what}");
    }
}

/// **Not done yet** (#1070, LLD proposed 10): an item its agent
/// finished goes back to that agent; a child's reopen goes through its
/// item; a plain reopen otherwise.
#[test]
fn not_done_yet_gives_it_back_to_the_agent_that_did_it() {
    let t = Tasks::open(&scratch("give-back")).unwrap();
    let n = names();
    let seat = n.seat_of(&InstanceKey::new("yuki", "j1")).unwrap();
    let item = given(&t, &seat, person("yuki"), person("yuki"));
    let child = hand_to(
        &t,
        &n,
        &item,
        &InstanceKey::new("yuki", "j1"),
        &human("yuki"),
        false,
    )
    .unwrap();
    t.append(
        &child.id,
        &child.conv,
        Some(agent("yuki", "j1")),
        act_from("close", Some("done".into()), None, Vec::new()).unwrap(),
    )
    .unwrap();
    t.append(
        &item.id,
        &item.origin,
        Some(agent("yuki", "j1")),
        act_from("close", Some("done".into()), None, Vec::new()).unwrap(),
    )
    .unwrap();
    let rows = t.rows().unwrap();
    let find = |id: &TaskId| rows.iter().find(|r| &r.id == id).unwrap().clone();
    let want = Some(GiveBack {
        item: item.id.clone(),
        reopen: true,
        agent: InstanceKey::new("yuki", "j1"),
    });
    assert_eq!(
        give_back(&rows, &find(&item.id), &human("yuki")),
        Ok(want.clone())
    );
    assert_eq!(
        give_back(&rows, &find(&child.id), &human("yuki")),
        Ok(want),
        "through its item"
    );
    assert!(
        give_back(&rows, &find(&child.id), &human("mia")).is_err(),
        "not hers"
    );
    // Yuki's own close is a plain reopen.
    let mine = given(&t, &seat, person("yuki"), person("yuki"));
    t.append(
        &mine.id,
        &mine.origin,
        Some(person("yuki")),
        act_from("close", None, None, Vec::new()).unwrap(),
    )
    .unwrap();
    let rows = t.rows().unwrap();
    let mine = rows.iter().find(|r| r.id == mine.id).unwrap();
    assert_eq!(give_back(&rows, mine, &human("yuki")), Ok(None));
}

/// Deploy's review of #1081 (I3): **a reopen on an older child goes to
/// whoever worked its item last**, as Not done yet on the item does --
/// never back to an agent a newer one followed.
#[test]
fn an_older_childs_reopen_goes_to_its_items_newest_child() {
    let t = Tasks::open(&scratch("give-back-newest")).unwrap();
    let mut n = names();
    n.add_instance(&human("yuki"), "j2", 4, "j2@x");
    let seat = n.seat_of(&InstanceKey::new("yuki", "j1")).unwrap();
    let item = given(&t, &seat, person("yuki"), person("yuki"));
    let find = |id: &TaskId| t.row_raw(id).unwrap().unwrap();
    let done = || act_from("close", Some("done".into()), None, Vec::new()).unwrap();
    let mut first = None;
    for a in ["j1", "j2"] {
        let c = hand_to(
            &t,
            &n,
            &find(&item.id),
            &InstanceKey::new("yuki", a),
            &human("yuki"),
            false,
        )
        .unwrap();
        first.get_or_insert(c.id.clone());
        t.append(&c.id, &c.conv, Some(agent("yuki", a)), done())
            .unwrap();
        t.append(&item.id, &item.origin, Some(agent("yuki", a)), done())
            .unwrap();
        if a == "j1" {
            t.append(
                &item.id,
                &item.origin,
                Some(person("yuki")),
                TaskAct::Reopened { note: None },
            )
            .unwrap();
        }
    }
    let rows = t.rows().unwrap();
    let old = rows.iter().find(|r| Some(&r.id) == first.as_ref()).unwrap();
    assert_eq!(
        give_back(&rows, old, &human("yuki")),
        Ok(Some(GiveBack {
            item: item.id.clone(),
            reopen: true,
            agent: InstanceKey::new("yuki", "j2"),
        }))
    );
}

/// **Only its person's no declines an asked row** (#1660): the harness writes
/// it from the ask (`asks::decline`), through the state table. To every
/// party -- its agent's `task_act`, a person's tap, the asking agent, its
/// person -- it is refused in the words it was before, and the row waits on.
/// Its poster may still withdraw one.
#[test]
fn only_its_persons_no_declines_an_asked_row() {
    let t = Tasks::open(&scratch("asked-no")).unwrap();
    let room = ConvId("trip".into());
    let asked = || {
        t.create_checked(
            NewRow {
                conv: room.clone(),
                by: Some(agent("yuki", "j1")),
                verb: Verb::Do,
                pointer: Pointer::new("poster").unwrap(),
                to: agent("mia", "m3"),
                title: Some("design the poster".into()),
                asked: true,
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap()
        .id
    };
    let no = || TaskAct::Declined {
        note: Some("not now".into()),
        files: Vec::new(),
        dropped: false,
    };
    let refused = |why: &str| {
        why.starts_with("This waits for ")
            && why.ends_with("'s person to say it may be done; nobody can decline it until then")
    };
    let (id, n) = (asked(), names());
    for who in [
        agent("mia", "m3"),
        person("mia"),
        agent("yuki", "j1"),
        person("yuki"),
    ] {
        match t.apply(&id, &room, &who, Action::Decline, no(), Some(&n), None) {
            Err(ApplyRefused::Not(why)) => assert!(refused(&why), "{who:?}: {why}"),
            other => panic!("{who:?}: {other:?}"),
        }
    }
    assert_eq!(t.row_raw(&id).unwrap().unwrap().state, State::Asked);
    let wrote = t
        .apply_as_harness(
            &id,
            &room,
            Some(person("mia")),
            Some(Action::Decline),
            no(),
            |r| r.state == State::Asked,
        )
        .unwrap();
    assert!(wrote.is_some(), "her no is written");
    assert_eq!(t.row_raw(&id).unwrap().unwrap().state, State::Declined);
    let other = asked();
    t.apply(
        &other,
        &room,
        &agent("yuki", "j1"),
        Action::Cancel,
        TaskAct::cancelled(None),
        Some(&n),
        None,
    )
    .unwrap();
    assert_eq!(t.row_raw(&other).unwrap().unwrap().state, State::Cancelled);
}
