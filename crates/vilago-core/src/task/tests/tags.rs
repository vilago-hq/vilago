//! **Tags on tasks** (#2080; `docs/designs/2026-11-29-tags-on-tasks.md`,
//! sections 1 to 3, and their tests in section 7): the form, lifting from a
//! title, the acts and the fold, who may tag, follow-ups copying -- and a tag
//! never widening who sees a task.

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
fn room(c: &str) -> ConvId {
    ConvId(c.into())
}
fn tags(t: &[&str]) -> Vec<String> {
    t.iter().map(|s| s.to_string()).collect()
}
fn titled(title: &str) -> NewRow {
    NewRow {
        title: Some(title.into()),
        ..Default::default()
    }
}
fn for_yuki() -> Option<ForWhom> {
    Some(ForWhom::Person {
        human: human("yuki"),
        unattended: false,
        call_when_done: false,
    })
}
/// A row made in `conv` by `by` for `to`, with `raised`'s other fields.
fn made(t: &Tasks, conv: &str, by: Party, to: Party, raised: NewRow) -> Row {
    let m = t
        .create(NewRow {
            conv: room(conv),
            by: Some(by),
            verb: Verb::Do,
            pointer: Pointer::new("tent").unwrap(),
            to,
            ..raised
        })
        .unwrap();
    t.row_raw(&m.id).unwrap().unwrap()
}
fn act(t: &Tasks, r: &Row, by: Party, act: TaskAct) -> Row {
    t.append(&r.id, &r.origin, Some(by), act).unwrap();
    t.row_raw(&r.id).unwrap().unwrap()
}
fn tag(w: &str) -> TaskAct {
    TaskAct::Tagged { tag: w.into() }
}
fn untag(w: &str) -> TaskAct {
    TaskAct::Untagged { tag: w.into() }
}
fn closed() -> TaskAct {
    TaskAct::Closed {
        decided: false,
        note: None,
        files: Vec::new(),
        links: Vec::new(),
    }
}

/// **The form** (§1): `#`, a letter, then up to 31 of `a-z0-9_-`, kept in
/// lower case. Not a number, and not a task id.
#[test]
fn a_tag_is_a_letter_then_up_to_31_more_in_lower_case() {
    assert_eq!(tag_of("#Parents").as_deref(), Some("parents"));
    assert_eq!(tag_of("parents").as_deref(), Some("parents"), "# optional");
    assert_eq!(tag_of("#open-day_2").as_deref(), Some("open-day_2"));
    assert_eq!(tag_of("#t").as_deref(), Some("t"));
    assert_eq!(tag_of("#t1a").as_deref(), Some("t1a"), "more than digits");
    let longest = format!("#a{}", "b".repeat(31));
    assert_eq!(tag_of(&longest).map(|t| t.len()), Some(32));
    assert_eq!(tag_of(&format!("{longest}c")), None, "33 is too long");
    for not in [
        "#2080",
        "#t123",
        "#T123",
        "t123",
        "C#",
        "#",
        "",
        "#a b",
        "#par.ents",
        "#parents,",
        "#é",
        "##parents",
        "#-a",
        "#_a",
    ] {
        assert_eq!(tag_of(not), None, "{not:?}");
    }
}

/// **Lifting a tag out of a title** (§1, pick 1): a `#word` in the form, at
/// the start or after a space, is taken out and the spaces close up. A
/// title that would be left empty keeps its words.
#[test]
fn a_tag_is_lifted_out_of_a_title_and_the_spaces_close_up() {
    let lifted = |s: &str, t: &[&str]| (s.to_string(), tags(t));
    assert_eq!(
        lift_tags("Call the bank #parents"),
        lifted("Call the bank", &["parents"])
    );
    assert_eq!(
        lift_tags("Call #Parents the bank #money"),
        lifted("Call the bank", &["parents", "money"])
    );
    assert_eq!(
        lift_tags("#parents call the bank"),
        lifted("call the bank", &["parents"])
    );
    for stays in [
        "Review #2075",
        "Close #t11799",
        "Fix the C# build",
        "Call (#parents)",
        "Call the bank #parents, then Mum",
        "No tags here",
    ] {
        assert_eq!(lift_tags(stays), lifted(stays, &[]), "{stays:?}");
    }
    assert_eq!(
        lift_tags("#parents"),
        lifted("#parents", &["parents"]),
        "a title left empty keeps its words, and is tagged"
    );
    assert_eq!(
        lift_tags("#parents #money"),
        lifted("#parents #money", &["parents", "money"])
    );
    assert_eq!(
        lift_tags("Lunch #food #Food"),
        lifted("Lunch", &["food"]),
        "the same tag once"
    );
    assert_eq!(
        lift_tags("Plan #a #b #c #d #e #f"),
        lifted("Plan #f", &["a", "b", "c", "d", "e"]),
        "five at most: a sixth stays in the title"
    );
}

/// **A row is made with its tags** (§1, §2): the store's `Created` carries
/// the tags -- lifted first, then those it's given, each once, at most five
/// -- and its title, as typed until [`LIFT_REMOVES_FROM_TITLE`], then
/// without them. A row with none writes none.
#[test]
fn a_row_is_made_with_the_tags_its_title_and_its_caller_give() {
    let t = Tasks::open(&scratch("tags-made")).unwrap();
    let yukis = |raised| made(&t, "seat-j1", agent("yuki", "j1"), person("yuki"), raised);
    let r = yukis(NewRow {
        tags: tags(&["#Money", "parents", "not a tag"]),
        ..titled("Call the bank #parents")
    });
    let title = if LIFT_REMOVES_FROM_TITLE {
        "Call the bank"
    } else {
        "Call the bank #parents"
    };
    assert_eq!(r.title.as_deref(), Some(title));
    assert_eq!(r.tags, tags(&["parents", "money"]));
    let line = serde_json::to_value(&t.history_raw(&r.id).unwrap()[0].act).unwrap();
    assert_eq!(line["title"], title);
    assert_eq!(line["tags"], serde_json::json!(["parents", "money"]));

    let plain = yukis(titled("Review #2075"));
    assert_eq!(plain.title.as_deref(), Some("Review #2075"));
    assert!(plain.tags.is_empty());
    let line = serde_json::to_value(&t.history_raw(&plain.id).unwrap()[0].act).unwrap();
    assert!(line.get("tags").is_none(), "{line}");

    let many = yukis(NewRow {
        tags: tags(&["d", "e", "f"]),
        ..titled("Plan #a #b #c")
    });
    assert_eq!(many.tags, tags(&["a", "b", "c", "d", "e"]));
}

/// **While the flag is off a title keeps its `#word`s** (j2 on #2091): with
/// [`LIFT_REMOVES_FROM_TITLE`] off, as it was before the Board drew tags,
/// "Call the bank #parents" is tagged `parents` and keeps its title as typed. With it
/// on, as the Board's chips (#2087) will have it, the title is "Call the
/// bank". The tests that make rows are written for either value.
#[test]
fn until_the_board_shows_tags_a_title_keeps_its_tag_words() {
    let typed = "Call the bank #parents";
    let made_as = |removes| title_and_tags(typed, removes);
    assert_eq!(made_as(false), (typed.to_string(), tags(&["parents"])));
    assert_eq!(
        made_as(true),
        ("Call the bank".to_string(), tags(&["parents"]))
    );
    assert_eq!(
        title_and_tags("#parents", true),
        ("#parents".to_string(), tags(&["parents"])),
        "a title left empty keeps its words either way"
    );
    assert_eq!(
        title_and_tags("Review #2075", false),
        ("Review #2075".to_string(), Vec::new())
    );
    let t = Tasks::open(&scratch("tags-kept")).unwrap();
    let r = made(&t, "seat-j1", person("yuki"), person("yuki"), titled(typed));
    let title = if LIFT_REMOVES_FROM_TITLE {
        "Call the bank"
    } else {
        typed
    };
    assert_eq!(r.title.as_deref(), Some(title), "as the flag has it");
    assert_eq!(r.tags, tags(&["parents"]), "and tagged either way");
}

/// **The acts and the fold** (§2): `Tagged` adds one and `Untagged` takes
/// it off, each with a note saying who, waking nobody and moving nothing. A
/// duplicate, a sixth, or one that isn't there changes nothing at all. An
/// ended row takes tags, and keeps them as it's reopened and handed on.
#[test]
fn tags_fold_in_the_order_added_and_a_repeat_changes_nothing() {
    let t = Tasks::open(&scratch("tags-fold")).unwrap();
    let r = made(
        &t,
        "seat-j1",
        agent("yuki", "j1"),
        person("yuki"),
        titled("Call the bank"),
    );
    assert!(r.tags.is_empty(), "a row from before has none");
    let r = act(&t, &r, person("yuki"), tag("parents"));
    let r = act(&t, &r, agent("yuki", "j1"), tag("#Money"));
    assert_eq!(r.tags, tags(&["parents", "money"]));
    let notes: Vec<_> = r
        .notes
        .iter()
        .map(|n| (n.act, n.text.as_str(), n.by.clone()))
        .collect();
    assert_eq!(
        notes,
        vec![
            ("tagged", "parents", Some(person("yuki"))),
            ("tagged", "money", Some(agent("yuki", "j1"))),
        ]
    );
    for nothing in [
        tag("parents"),
        tag("#PARENTS"),
        untag("garden"),
        tag("#2080"),
    ] {
        let again = act(&t, &r, person("yuki"), nothing.clone());
        assert_eq!(
            again, r,
            "{nothing:?} changes nothing, not even its last move"
        );
    }
    let r = act(&t, &r, person("yuki"), untag("#parents"));
    assert_eq!(r.tags, tags(&["money"]));
    let last = r.notes.last().unwrap();
    assert_eq!((last.act, last.text.as_str()), ("untagged", "parents"));
    let mut r = r;
    for w in ["a", "b", "c", "d"] {
        r = act(&t, &r, person("yuki"), tag(w));
    }
    assert_eq!(r.tags, tags(&["money", "a", "b", "c", "d"]));
    assert_eq!(act(&t, &r, person("yuki"), tag("sixth")), r, "five at most");

    let state = r.state;
    let r = act(&t, &r, person("yuki"), closed());
    let tr = t
        .append(&r.id, &r.origin, Some(person("yuki")), untag("a"))
        .unwrap();
    let r = t.row_raw(&r.id).unwrap().unwrap();
    assert_eq!(
        (r.state, r.tags.clone()),
        (State::Closed, tags(&["money", "b", "c", "d"])),
        "an ended row takes tags (it was {state:?})"
    );
    assert!(crate::wake::wakes_for(&[tr], std::slice::from_ref(&r)).is_empty());
    let r = act(&t, &r, person("yuki"), TaskAct::Reopened { note: None });
    let r = act(
        &t,
        &r,
        person("yuki"),
        TaskAct::Reassigned { to: person("ana") },
    );
    assert_eq!(
        r.tags,
        tags(&["money", "b", "c", "d"]),
        "kept, as its title is"
    );

    for a in [tag("x"), untag("x")] {
        assert_eq!(
            (a.wakes(), a.state(), a.note()),
            (Wakes::Nobody, None, None)
        );
        assert!(a.produced().is_empty() && a.links().is_empty(), "no result");
    }
    assert_eq!((tag("x").said(), untag("x").said()), ("tagged", "untagged"));

    let s = made(
        &t,
        "seat-j1",
        person("yuki"),
        person("yuki"),
        titled("Water the plants"),
    );
    let s = act(&t, &s, person("yuki"), tag("garden"));
    assert!(act(&t, &s, person("yuki"), untag("garden")).tags.is_empty());
}

/// **A rollback loses only the tags** (§2, §7): an older build skips a line
/// whose act it doesn't know, as `tagged` is to it, and its `Created` takes
/// a field it doesn't know, as `tags` is. Pinned with an act and a field
/// this build doesn't know either.
#[test]
fn an_unknown_act_and_an_unknown_created_field_fold_to_the_same_rows() {
    let plain = Tasks::open(&scratch("tags-rollback")).unwrap();
    let r = made(
        &plain,
        "room",
        agent("yuki", "j2"),
        agent("yuki", "j1"),
        titled("pack the tent"),
    );
    act(&plain, &r, agent("yuki", "j1"), TaskAct::Claimed);
    let mut lines: Vec<serde_json::Value> = plain
        .all()
        .unwrap()
        .iter()
        .map(|t| serde_json::to_value(t).unwrap())
        .collect();
    let next = lines.last().unwrap()["seq"].as_u64().unwrap() + 1;
    lines[0]["act"]["colour"] = serde_json::json!("red");
    let mut unknown = lines[1].clone();
    unknown["seq"] = serde_json::json!(next);
    unknown["act"] = serde_json::json!({"act": "sparkled", "how": "brightly"});
    lines.push(unknown);
    let more = scratch("tags-rollback-more");
    std::fs::create_dir_all(&more).unwrap();
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(more.join("tasks.jsonl"), text).unwrap();
    let read = Tasks::open(&more).unwrap();
    assert_eq!(
        read.all().unwrap().len(),
        2,
        "the unknown act's line is skipped"
    );
    assert_eq!(read.rows().unwrap(), plain.rows().unwrap());
}

/// **Who may tag** (§2, pick 5): `authorize`'s `"tag"` and `"untag"` are its
/// `"note"` rule, for every party on every kind of row, word for word. An
/// asked row and an ended row take them as they take notes; an approval row
/// takes none.
#[test]
fn whoever_may_note_a_row_may_tag_it_and_nobody_else() {
    let t = Tasks::open(&scratch("tags-who")).unwrap();
    let item = made(
        &t,
        "seat-j1",
        agent("yuki", "j1"),
        person("yuki"),
        NewRow {
            for_whom: for_yuki(),
            ..titled("Call the bank")
        },
    );
    let gift = made(
        &t,
        "pair",
        person("ana"),
        person("yuki"),
        titled("Bring the chairs"),
    );
    let work = made(
        &t,
        "seat-j1",
        agent("yuki", "j1"),
        agent("yuki", "j2"),
        NewRow {
            for_whom: for_yuki(),
            ..titled("Book the bus")
        },
    );
    let asked = made(
        &t,
        "family",
        agent("ana", "a1"),
        agent("yuki", "j2"),
        NewRow {
            asked: true,
            ..titled("Fix the gate")
        },
    );
    let ended = act(&t, &work, agent("yuki", "j2"), closed());
    let approval = made(
        &t,
        "seat-j1",
        agent("yuki", "j1"),
        person("yuki"),
        NewRow {
            approval: Some("installs:1".into()),
            ..titled("Install ripgrep")
        },
    );
    let everyone = [
        person("yuki"),
        person("ana"),
        person("sam"),
        agent("yuki", "j1"),
        agent("yuki", "j2"),
        agent("ana", "a1"),
        agent("sam", "s1"),
    ];
    let (mut yes, mut no) = (0, 0);
    for r in [&item, &gift, &work, &asked, &ended] {
        for p in &everyone {
            let note = authorize(r, p, "note");
            for a in ["tag", "untag"] {
                assert_eq!(authorize(r, p, a), note, "{a} {:?} by {p:?}", r.title);
            }
            if note.is_ok() {
                yes += 1
            } else {
                no += 1
            }
        }
    }
    assert!(yes > 0 && no > 0, "some may and some may not: {yes}, {no}");
    for p in &everyone {
        assert!(authorize(&approval, p, "tag").is_err(), "{p:?}");
    }

    // Through the one function that moves a row.
    t.apply(
        &item.id,
        &item.origin,
        &person("yuki"),
        Action::Tag,
        tag("money"),
        None,
        None,
    )
    .unwrap();
    assert_eq!(t.row_raw(&item.id).unwrap().unwrap().tags, tags(&["money"]));
    let refused = t.apply(
        &item.id,
        &item.origin,
        &person("sam"),
        Action::Untag,
        untag("money"),
        None,
        None,
    );
    let words = authorize(&item, &person("sam"), "note").unwrap_err();
    assert!(
        matches!(&refused, Err(ApplyRefused::Not(w)) if *w == words),
        "{refused:?}"
    );
}

/// **Follow-ups copy tags when made** (§3, decision 2): from each row in its
/// `after`, in order, from `within`, and from `parent`, after its own, up to
/// five. And from the item a repeat repeats, which is the same task again.
/// After that each row is on its own.
#[test]
fn a_follow_up_copies_its_tags_and_then_keeps_its_own() {
    let t = Tasks::open(&scratch("tags-copy")).unwrap();
    let (j1, j2) = (agent("yuki", "j1"), agent("yuki", "j2"));
    let dev = |raised| made(&t, "dev", agent("yuki", "j1"), agent("yuki", "j2"), raised);
    let a = dev(NewRow {
        tags: tags(&["outing", "kids"]),
        ..titled("plan the day")
    });
    let b = dev(titled("#food lunch"));
    let c = dev(NewRow {
        after: vec![b.id.clone(), a.id.clone()],
        ..titled("book the bus #trip")
    });
    assert_eq!(
        c.tags,
        tags(&["trip", "food", "outing", "kids"]),
        "its own, then each after's, in order"
    );
    let d = dev(NewRow {
        after: vec![c.id.clone()],
        tags: tags(&["x", "y"]),
        ..titled("pay")
    });
    assert_eq!(d.tags, tags(&["x", "y", "trip", "food", "outing"]), "five");

    // Raised while working a tagged row, wherever.
    let w = made(
        &t,
        "seat-j2",
        j2.clone(),
        j2.clone(),
        NewRow {
            within: Some(a.id.clone()),
            ..titled("ring the coach firm")
        },
    );
    assert_eq!(w.tags, tags(&["outing", "kids"]));

    // A person's item, its agent's child, and its repeat.
    let item = made(
        &t,
        "seat-j1",
        j1.clone(),
        person("yuki"),
        titled("Call the bank #parents"),
    );
    let child = made(
        &t,
        "seat-j1",
        person("yuki"),
        j1.clone(),
        NewRow {
            parent: Some(item.id.clone()),
            ..titled("Call the bank")
        },
    );
    assert_eq!(child.tags, tags(&["parents"]));
    let again = made(
        &t,
        "seat-j1",
        person("yuki"),
        person("yuki"),
        NewRow {
            repeats: Some(item.id.clone()),
            ..titled("Call the bank")
        },
    );
    assert_eq!(again.tags, tags(&["parents"]));

    // Through `create_checked` too, as `hand_to` makes a child.
    let checked = t
        .create_checked(
            NewRow {
                conv: room("dev"),
                by: Some(j1.clone()),
                verb: Verb::Do,
                pointer: Pointer::new("tent").unwrap(),
                to: j2.clone(),
                after: vec![a.id.clone()],
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
    let checked = t.row_raw(&checked.id).unwrap().unwrap();
    assert_eq!(checked.tags, tags(&["outing", "kids"]));

    // And then each is on its own.
    act(&t, &child, person("yuki"), untag("parents"));
    act(&t, &item, person("yuki"), tag("money"));
    let now = |r: &Row| t.row_raw(&r.id).unwrap().unwrap().tags;
    assert_eq!(now(&item), tags(&["parents", "money"]));
    assert_eq!((now(&child), now(&again)), (Vec::new(), tags(&["parents"])));
}

/// **A copy doesn't reach across** (§7): a follow-up gets no tags from a row
/// its poster can't see -- Ana's, in Family, which Yuki's agent isn't in. Made
/// in Family, where its poster is, it does.
#[test]
fn a_follow_up_copies_nothing_from_a_row_its_poster_cannot_see() {
    let t = Tasks::open(&scratch("tags-across")).unwrap();
    let anas = made(
        &t,
        "family",
        agent("ana", "a1"),
        person("ana"),
        titled("Book Mum's eye test #parents"),
    );
    let j1 = agent("yuki", "j1");
    let seat = BTreeSet::from([room("seat-j1")]);
    assert!(!may_see(&anas, &j1, &seat, &crate::Humans::default()));
    let mine = made(
        &t,
        "seat-j1",
        j1.clone(),
        person("yuki"),
        NewRow {
            after: vec![anas.id.clone()],
            within: Some(anas.id.clone()),
            ..titled("Ring the pharmacy")
        },
    );
    assert!(mine.tags.is_empty(), "{:?}", mine.tags);
    let there = made(
        &t,
        "family",
        j1,
        person("yuki"),
        NewRow {
            after: vec![anas.id.clone()],
            ..titled("Ring the pharmacy")
        },
    );
    assert_eq!(there.tags, tags(&["parents"]), "seen there, as its room's");
}

/// **A tag never widens who sees a task** (§7): who may see a row, what a
/// group's card may carry, its scope, its parties and its readers are the
/// same before a tag, with one, and after it's taken off -- for a person's
/// item, an agent's row and a group's row.
#[test]
fn a_tag_changes_nobody_who_sees_or_reads_a_row() {
    let mut names = crate::Humans::default();
    for (id, name) in [("yuki", "Yuki"), ("ana", "Ana"), ("sam", "Sam")] {
        names.add_human(id, name, &format!("{id}@x"));
    }
    let t = Tasks::open(&scratch("tags-seen")).unwrap();
    let rows = [
        made(
            &t,
            "seat-j1",
            agent("yuki", "j1"),
            person("yuki"),
            NewRow {
                for_whom: for_yuki(),
                ..titled("Call the bank")
            },
        ),
        made(
            &t,
            "seat-j1",
            agent("yuki", "j1"),
            agent("yuki", "j2"),
            NewRow {
                for_whom: for_yuki(),
                ..titled("Book the bus")
            },
        ),
        made(
            &t,
            "family",
            agent("ana", "a1"),
            agent("yuki", "j2"),
            titled("Fix the gate"),
        ),
    ];
    let everyone = [
        person("yuki"),
        person("ana"),
        person("sam"),
        agent("yuki", "j1"),
        agent("yuki", "j2"),
        agent("ana", "a1"),
    ];
    let rooms: [&[&str]; 4] = [&[], &["seat-j1"], &["family"], &["seat-j1", "family"]];
    let seen = |r: &Row| {
        let mut may = Vec::new();
        for p in &everyone {
            for rs in rooms {
                let member_of: BTreeSet<ConvId> = rs.iter().map(|c| room(c)).collect();
                may.push(may_see(r, p, &member_of, &names));
            }
        }
        for card in ["seat-j1", "family"] {
            for people in [vec![human("yuki")], vec![human("yuki"), human("ana")]] {
                may.push(all_may_see(r, &room(card), &people, &names));
            }
        }
        (may, readers(r, &names), r.scope(&names), parties(r))
    };
    for r in &rows {
        let before = seen(r);
        let tagged = act(&t, r, r.addressee.clone(), tag("private"));
        assert_eq!(tagged.tags, tags(&["private"]));
        assert_eq!(seen(&tagged), before, "{:?}, tagged", r.title);
        let untagged = act(&t, &tagged, r.addressee.clone(), untag("private"));
        assert!(untagged.tags.is_empty());
        assert_eq!(seen(&untagged), before, "{:?}, untagged", r.title);
    }
}

/// **A near miss** (decision 5): a new tag one letter or a plural from one
/// in use; never one already there, nor a word that isn't a tag.
#[test]
fn a_near_miss_is_new_and_one_letter_or_a_plural_away() {
    let had = tags(&["parents", "garden"]);
    assert_eq!(near_miss("#parent", &had), Some(&had[0]));
    assert_eq!(near_miss("parnts", &had), Some(&had[0]));
    assert_eq!(near_miss("gardens", &had), Some(&had[1]));
    assert_eq!(near_miss("parents", &had), None, "not new");
    assert_eq!(near_miss("money", &had), None);
    assert_eq!(near_miss("#2080", &had), None, "not a tag");
}

/// **What's left and the tags in use** (§4, §5): with 25 done `#garden` rows
/// and none open, `open: 0, done: 25`, and no tag in use; a Someday row counts
/// open, a deleted one neither; open rows newest first, in how many chats;
/// the ended ones paged.
#[test]
fn whats_left_counts_open_and_done_and_the_tags_in_use_only_open() {
    let t = Tasks::open(&scratch("tags-left")).unwrap();
    let yukis = |conv: &str, title: &str| {
        made(
            &t,
            conv,
            person("yuki"),
            person("yuki"),
            NewRow {
                tags: tags(&["garden"]),
                ..titled(title)
            },
        )
    };
    for i in 0..25 {
        let r = yukis("seat-j1", &format!("weed bed {i}"));
        act(&t, &r, person("yuki"), closed());
    }
    let rows = t.rows().unwrap();
    let left = whats_left(&rows, "#Garden", LEFT_ENDED_PAGE).unwrap();
    assert_eq!(
        (
            left.open,
            left.done,
            left.chats,
            left.rows.len(),
            left.ended.len(),
            left.more
        ),
        (0, 25, 0, 0, 20, true)
    );
    assert!(tags_in_use(&rows).is_empty(), "no open #garden");
    let someday = yukis("seat-j1", "plant the roses");
    act(
        &t,
        &someday,
        person("yuki"),
        TaskAct::PutOff {
            step: 4,
            until: None,
        },
    );
    yukis("family", "fix the fence");
    let deleted = yukis("seat-j1", "mow the lawn");
    act(
        &t,
        &deleted,
        person("yuki"),
        TaskAct::Declined {
            note: None,
            files: Vec::new(),
            dropped: true,
        },
    );
    let rows = t.rows().unwrap();
    let left = whats_left(&rows, "garden", 5).unwrap();
    assert_eq!((left.open, left.done, left.chats), (2, 25, 2));
    let titles: Vec<_> = left.rows.iter().map(|r| r.headline().to_string()).collect();
    assert_eq!(titles, ["fix the fence", "plant the roses"], "newest first");
    assert_eq!((left.ended.len(), left.more), (5, true));
    assert_eq!(tags_in_use(&rows), vec![("garden".to_string(), 2)]);
    assert_eq!(
        tags_in_use_line(&rows).as_deref(),
        Some("Tags in use: #garden (2 open)")
    );
    assert!(whats_left(&rows, "#2080", 5).is_none());
}

/// **The tag form is one form** (#2087): the Board's page reads a word the
/// way [`tag_of`] and [`lift_tags`] do, and both run the same cases, the
/// Board's test (`77-tags.test.mjs`) the other half of this one.
#[test]
fn the_tag_form_is_the_boards_too() {
    use crate::task::tags::{lift_tags, tag_of};
    let cases: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../vilago-board/test/fixtures/tag-form.json"
    ))
    .unwrap();
    for c in cases["tag_of"].as_array().unwrap() {
        let word = c[0].as_str().unwrap();
        assert_eq!(tag_of(word).as_deref(), c[1].as_str(), "{word:?}");
    }
    for c in cases["lift"].as_array().unwrap() {
        let title = c[0].as_str().unwrap();
        let want: Vec<String> = c[2]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t.as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            lift_tags(title),
            (c[1].as_str().unwrap().to_string(), want),
            "{title:?}"
        );
    }
}
