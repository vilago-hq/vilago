use super::*;
use crate::ids::ConvId;

fn party() -> Party {
    Party::Agent {
        instance: crate::InstanceKey::new("yuki", "j1"),
    }
}

fn created(seq: u64, conv: &str) -> Transition {
    Transition {
        id: TaskId("t1".into()),
        seq,
        at: seq,
        conv: ConvId(conv.into()),
        by: None,
        act: TaskAct::Created {
            follows: Vec::new(),
            within: None,
            approval: None,
            title: None,
            verb: Verb::Do,
            pointer: Pointer("docs/spec.md".into()),
            to: party(),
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
    }
}

fn moved(seq: u64, conv: &str, act: TaskAct) -> Transition {
    Transition {
        id: TaskId("t1".into()),
        seq,
        at: seq,
        conv: ConvId(conv.into()),
        by: None,
        act,
    }
}

fn fold(ts: &[Transition]) -> Row {
    Row::fold(ts, &TaskId("t1".into())).unwrap()
}

/// **The defect this field exists for.** The room was looked up at the call
/// site, from the incremental batch of transitions newer than the wake
/// cursor. A row released by [`crate::waiting_on`] has its `Created` below
/// that batch by construction -- the batch holds the PREDECESSOR's close --
/// so the lookup could not succeed, and the fallback was a room nobody is
/// in. MEASURED live 2026-09-17: the build row for a webXDC game ran in
/// `shared/unrouted/`, re-wrote the spec it could not find there, and built
/// into a folder no one in the room could see.
///
/// Folded here, the answer is on the row before any caller sees it.
#[test]
fn a_row_carries_the_room_it_was_raised_in() {
    assert_eq!(fold(&[created(1, "crew2")]).conv, ConvId("crew2".into()));
}

/// **Where it LAST moved, not where it was asked for.** A row asked for in
/// one room and closed in another belongs to the room it was closed in,
/// because that is where the person watching it is -- the same rule
/// `last_moved` follows, folded from the same transition.
#[test]
fn a_row_that_moved_rooms_belongs_to_the_one_it_last_moved_in() {
    let r = fold(&[
        created(1, "crew1"),
        moved(2, "crew1", TaskAct::Claimed),
        moved(
            9,
            "crew2",
            TaskAct::Closed {
                decided: false,
                note: None,
                files: Vec::new(),
                links: Vec::new(),
            },
        ),
    ]);
    assert_eq!(r.conv, ConvId("crew2".into()));
    assert_eq!(r.last_moved, 9, "and it agrees with the seq it came from");
}

/// **`origin` is the one that does not move**, and that is the whole
/// reason it exists beside `conv`.
///
/// `conv` answers "where did this last happen", which is right for a
/// reader and wrong for everything else: it changes under anybody who acts
/// on the row from another chat, so a board refreshed by it, a folder
/// keyed by it or a wake aimed at it follows the row wherever the last
/// person to touch it happened to be. `origin` answers "which room is this
/// row's", once, from the `Created` transition.
#[test]
fn the_room_a_row_was_asked_for_in_never_moves() {
    let r = fold(&[
        created(1, "crew1"),
        moved(2, "seat-j1", TaskAct::Claimed),
        moved(
            9,
            "crew2",
            TaskAct::Closed {
                decided: false,
                note: None,
                files: Vec::new(),
                links: Vec::new(),
            },
        ),
    ]);
    assert_eq!(r.conv, ConvId("crew2".into()), "last moved in crew2");
    assert_eq!(
        r.origin,
        ConvId("crew1".into()),
        "but it was asked for in crew1, and two transitions elsewhere did \
             not change that"
    );
}

/// A row that never moves has one room and both fields say so. Held
/// because it is the case where a reader could not tell the two apart, and
/// so the case where a caller reaching for the wrong one looks correct.
#[test]
fn a_row_that_stayed_put_has_the_same_answer_twice() {
    let r = fold(&[created(1, "crew1"), moved(2, "crew1", TaskAct::Claimed)]);
    assert_eq!(r.conv, r.origin);
    assert_eq!(r.origin, ConvId("crew1".into()));
}

/// Every act moves it, not only the ones that change state -- a claim in
/// another room is still where the row now is.
#[test]
fn every_transition_moves_the_room_not_only_the_terminal_ones() {
    let r = fold(&[created(1, "crew1"), moved(4, "crew2", TaskAct::Claimed)]);
    assert_eq!(r.conv, ConvId("crew2".into()));
}

/// A transition before the `Created` is not a row at all, so there is no
/// room to name and no row to hang one on. The wake path skips these rather
/// than inventing somewhere for them to be.
#[test]
fn a_transition_with_no_create_folds_to_no_row() {
    assert!(Row::fold(&[moved(1, "crew1", TaskAct::Claimed)], &TaskId("t1".into())).is_none());
}
