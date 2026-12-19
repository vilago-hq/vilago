//! **After an update, the founder gets a row saying what to test** (#1014;
//! `docs/designs/2026-10-11-live-checks-lld.md`).
//!
//! A builder adds a check to `crates/vilago/live-checks.toml` with a PR a
//! person can see. The file is built in, so a deploy carries it. At boot each
//! check not yet posted on this install becomes one row for the founder, in
//! their one-to-one with their first agent, raised by the harness: Done says
//! it worked, Decline with a note says it didn't. `live-checks.json` holds
//! the ids posted here, and the board is the second record: a check whose
//! row is already there is not raised again.

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use vilago_core::json;
use vilago_core::ConvId;
use vilago_home::here::Here;

/// The checks this build carries.
const CARRIED: &str = include_str!("../live-checks.toml");

/// One thing for the founder to try after an update.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Check {
    /// The issue it checks: posted once per install.
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) steps: String,
    /// **What it waits for** (#1023, deploy): nothing, or the ring's door,
    /// so a check ships before what it tries is on. See [`due`].
    #[serde(default)]
    pub(crate) needs: Option<Need>,
}

/// What a check can wait for.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub(crate) enum Need {
    /// The Pebble ring's door, opened by `VILAGO_PEBBLE_URL`.
    #[serde(rename = "pebble-door")]
    PebbleDoor,
    /// **The proxy, running** (Ponto step 3): `[proxy]` in `config.toml`,
    /// and started.
    #[serde(rename = "proxy")]
    Proxy,
}

/// **Whether a check is due on this boot**: one waiting for the ring's door
/// stays unposted until a boot with the door configured, and one waiting for
/// the proxy until a boot with it running.
pub(crate) fn due(c: &Check, door: bool, proxy: bool) -> bool {
    match c.needs {
        None => true,
        Some(Need::PebbleDoor) => door,
        Some(Need::Proxy) => proxy,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    check: Vec<Check>,
}

/// **The checks in `text`, each one fit to be a row** (LLD step 1): an id
/// of one word, used once; a title that fits once "Test: " is put before it
/// (ruling 2); steps that fit in a note with [`ANSWER`] after them. The
/// error names the check.
pub(crate) fn parse(text: &str) -> Result<Vec<Check>, String> {
    let file: File = toml::from_str(text).map_err(|e| format!("live-checks.toml: {e}"))?;
    let mut ids = BTreeSet::new();
    for c in &file.check {
        if c.id.is_empty() || c.id.chars().any(char::is_whitespace) {
            return Err(format!(
                "a check's id is one word, like \"884\"; this one is {:?}",
                c.id
            ));
        }
        if !ids.insert(c.id.as_str()) {
            return Err(format!("check {} is listed twice", c.id));
        }
        if c.title.trim().is_empty() {
            return Err(format!("check {} has no title", c.id));
        }
        vilago_core::title(&row_title(c)).map_err(|e| format!("check {}: {e}", c.id))?;
        if c.steps.trim().is_empty() {
            return Err(format!("check {} has no steps", c.id));
        }
        vilago_core::check_note(Some(&note_of(c))).map_err(|e| format!("check {}: {e}", c.id))?;
    }
    Ok(file.check)
}

/// **How the founder answers a test**, in the card's own words (#1014
/// review; the Tasks CX's, Yuki 10-16): put after every check's steps, so a
/// row says what happened -- Closed it worked, open with a note it didn't,
/// deleted it was skipped.
const ANSWER: &str = "Tap Done if it worked. If it didn't, add a note saying what happened and \
                      leave it open. Delete it to skip.";

/// The row's note: the steps, then [`ANSWER`].
pub(crate) fn note_of(c: &Check) -> String {
    format!("{}\n\n{ANSWER}", c.steps.trim())
}

/// The row's title: "Test: <title>".
pub(crate) fn row_title(c: &Check) -> String {
    format!("Test: {}", c.title.trim())
}

/// The row's pointer: `live-check:<id>`.
pub(crate) fn pointer_of(c: &Check) -> vilago_core::Pointer {
    vilago_core::Pointer(format!("live-check:{}", c.id))
}

/// `live-checks.json`: the checks posted on this install, by id.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Posted {
    #[serde(default)]
    pub(crate) ids: BTreeSet<String>,
}

pub(crate) fn posted(home: &Path) -> json::Store<Posted> {
    json::Store::new(home.join("live-checks.json"))
}

/// **Each check not yet posted here, as a row for the founder** (LLD steps
/// 3-4). Returns the founder's seat and the ids raised now; `None`, with
/// nothing posted or recorded, when there is no founder or they have no
/// agent yet (ruling 3).
///
/// Raised by the harness (`by: None`), addressed to and for the founder
/// (decisions 1 and 3), in their one-to-one with their first agent. Recorded
/// after it is raised, and a check whose row is already on the board is
/// recorded and not raised again (ruling 1): a crash between the two, or a
/// `live-checks.json` that did not parse, posts nothing twice.
pub(crate) fn post_new(
    home: &Path,
    registry: &vilago_core::Humans,
    checks: &[Check],
) -> Result<Option<(ConvId, Vec<String>)>> {
    let Some(founder) = registry.operator().cloned() else {
        return Ok(None);
    };
    let Some(seat) = registry
        .first_agent_of(&founder)
        .and_then(|a| registry.seat_of(&a.key()))
    else {
        return Ok(None);
    };
    let recorded = posted(home).load().ids;
    let tasks = vilago_core::Tasks::open(home)?;
    let to = vilago_core::Party::Human {
        human: founder.clone(),
    };
    let on_board: BTreeSet<String> = tasks
        .for_party(&to)?
        .into_iter()
        .map(|r| r.pointer.0)
        .collect();
    let mut now = Vec::new();
    for c in checks.iter().filter(|c| !recorded.contains(&c.id)) {
        let pointer = pointer_of(c);
        if !on_board.contains(&pointer.0) {
            tasks
                .create_checked(
                    vilago_core::NewRow {
                        conv: seat.clone(),
                        verb: vilago_core::Verb::Do,
                        pointer,
                        to: to.clone(),
                        note: Some(note_of(c)),
                        title: Some(row_title(c)),
                        for_whom: Some(vilago_core::ForWhom::Person {
                            human: founder.clone(),
                            unattended: false,
                            call_when_done: false,
                        }),
                        ..Default::default()
                    },
                    |_| Ok(()),
                )
                .with_context(|| format!("post live check {}", c.id))?;
            now.push(c.id.clone());
        }
        posted(home).update(|p| {
            p.ids.insert(c.id.clone());
        })?;
    }
    Ok(Some((seat, now)))
}

/// **The new checks, posted and shown** (LLD step 3): when any was posted,
/// the card in the founder's one-to-one with their first agent is refreshed
/// so the row is seen now. `refresh_seat_card` rather than `refresh_board`,
/// which reaches only a chat already open: this one opens it if it must.
pub(crate) async fn show_new(at: Here<'_>, checks: &[Check]) -> Result<Vec<String>> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let Some((_, now)) = post_new(home, &st.registry, checks)? else {
        return Ok(Vec::new());
    };
    if !now.is_empty() {
        println!(
            "vilago: posted {} live check(s) for the founder: {}",
            now.len(),
            now.join(", ")
        );
        let first = st
            .registry
            .operator()
            .and_then(|f| st.registry.first_agent_of(f))
            .map(|a| a.key());
        if let Some(key) = first {
            crate::board::refresh_seat_card(home, accounts, &st.registry, &key, &[]).await?;
        }
    }
    Ok(now)
}

/// **At boot, the checks this build carries** (`serve.rs`). A file that
/// does not parse posts nothing (ruling 4); its test keeps it from the gate.
pub(crate) async fn at_boot(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let door = matches!(crate::pebble::door::from_env(), Ok(Some(_)));
    let proxy = crate::proxy::is_running(home);
    let checks: Vec<Check> = parse(CARRIED)
        .map_err(anyhow::Error::msg)?
        .into_iter()
        .filter(|c| due(c, door, proxy))
        .collect();
    show_new(Here::new(home, accounts, st), &checks)
        .await
        .map(|_| ())
}

#[cfg(test)]
mod the_file {
    use super::*;

    const TRY: &str = r#"
[[check]]
id = "t1"
title = "Close a row an agent asked for"
steps = """
1. Open the Board.
2. Tap Done on a row an agent asked of you.
"""
"#;

    /// **A check can wait for the ring's door** (#1023, deploy): one that
    /// `needs = "pebble-door"` is due only where `VILAGO_PEBBLE_URL` opens
    /// it, so it ships with the door off and posts at the first boot with it
    /// on. Anything else in `needs` is a mistake caught here.
    #[test]
    fn a_check_can_wait_for_the_rings_door() {
        let door = format!("{TRY}needs = \"pebble-door\"\n");
        let c = &parse(&door).unwrap()[0];
        assert!(!due(c, false, true), "no door, not yet");
        assert!(due(c, true, false));
        assert!(
            due(&parse(TRY).unwrap()[0], false, false),
            "a check that needs nothing"
        );
        let e = parse(&format!("{TRY}needs = \"pebble\"\n")).unwrap_err();
        assert!(e.contains("needs") || e.contains("unknown variant"), "{e}");
        let ring = parse(CARRIED)
            .unwrap()
            .into_iter()
            .find(|c| c.id == "1023")
            .expect("1023");
        assert!(
            !due(&ring, false, true),
            "the ring's check waits for its door"
        );
    }

    /// **A check can wait for the proxy** (Ponto step 3): `needs = "proxy"`
    /// is due only on a boot where it runs, so the proxy's check ships while
    /// `[proxy]` is off and posts once someone turns it on.
    #[test]
    fn a_check_can_wait_for_the_proxy() {
        let c = &parse(&format!("{TRY}needs = \"proxy\"\n")).unwrap()[0];
        assert!(!due(c, true, false), "no proxy, not yet");
        assert!(due(c, false, true));
        let proxy = parse(CARRIED)
            .unwrap()
            .into_iter()
            .find(|c| c.id == "1263")
            .expect("1263");
        assert!(!due(&proxy, true, false), "the proxy's check waits for it");
        assert!(due(&proxy, false, true));
    }

    /// **What this build carries is fit to post**: a bad entry fails here,
    /// at the gate, and not at boot.
    #[test]
    fn the_checks_this_build_carries_are_fit_to_post() {
        parse(CARRIED).unwrap();
    }

    /// **This build carries iCloud's check** (#1017 §8): link iCloud, then a
    /// mail and a test event, for the founder to try after the update.
    #[test]
    fn this_build_carries_iclouds_check() {
        let checks = parse(CARRIED).unwrap();
        let c = checks
            .iter()
            .find(|c| c.id == "1017")
            .expect("the iCloud check");
        assert_eq!(c.title, "Link iCloud, then mail and a test event");
    }

    /// **A check is read as written**, steps with their line breaks; its row
    /// is titled "Test: …" and points at `live-check:<id>`.
    #[test]
    fn a_check_is_read_with_its_title_and_steps() {
        let c = parse(TRY).unwrap();
        assert_eq!(
            c,
            vec![Check {
                id: "t1".into(),
                title: "Close a row an agent asked for".into(),
                steps: "1. Open the Board.\n2. Tap Done on a row an agent asked of you.\n".into(),
                needs: None,
            }]
        );
        assert_eq!(row_title(&c[0]), "Test: Close a row an agent asked for");
        assert_eq!(pointer_of(&c[0]).0, "live-check:t1");
        assert_eq!(parse("").unwrap(), vec![], "a file with no checks");
    }

    /// **A check that could not be a row is refused, by name** (rulings 2
    /// and 5).
    #[test]
    fn a_bad_check_is_refused_by_name() {
        let one = |id: &str, title: &str, steps: &str| {
            format!("[[check]]\nid = {id:?}\ntitle = {title:?}\nsteps = {steps:?}\n")
        };
        let long_title = "x".repeat(295);
        let long_steps = "y".repeat(501);
        let cases = [
            (
                format!("{}{}", one("t1", "a", "b"), one("t1", "c", "d")),
                "check t1 is listed twice",
            ),
            (one("two words", "a", "b"), "one word"),
            (one("", "a", "b"), "one word"),
            (one("t1", "", "b"), "check t1 has no title"),
            (
                one("t1", &long_title, "b"),
                "check t1: a title is at most 300 characters; this one is 301",
            ),
            (one("t1", "a\nb", "c"), "check t1: a title is one line"),
            (one("t1", "a", "  "), "check t1 has no steps"),
            (
                one("t1", "a", &long_steps),
                "check t1: a note is at most 500 characters",
            ),
            // Fits alone, but not with how to answer after it (#1014 review).
            (
                one("t1", "a", &"y".repeat(500)),
                "check t1: a note is at most 500 characters",
            ),
            (
                format!("{}owner = \"yuki\"\n", one("t1", "a", "b")),
                "unknown field",
            ),
        ];
        for (text, said) in cases {
            let e = parse(&text).unwrap_err();
            assert!(e.contains(said), "{text:?} gave {e:?}");
        }
    }

    /// **The file says how long steps may be**: what's left of a note once
    /// how to answer is put after them, so a check written to the stated
    /// length fits, and one more character doesn't.
    #[test]
    fn steps_fit_the_length_the_file_states() {
        let one =
            |steps: &str| format!("[[check]]\nid = \"t1\"\ntitle = \"a\"\nsteps = {steps:?}\n");
        assert!(
            CARRIED.contains("steps: at most 392 characters"),
            "live-checks.toml states the limit"
        );
        parse(&one(&"y".repeat(392))).unwrap();
        assert!(
            parse(&one(&"y".repeat(393))).is_err(),
            "one more is refused"
        );
    }
}

#[cfg(test)]
mod posting {
    use super::*;

    fn check(id: &str) -> Check {
        Check {
            id: id.into(),
            title: format!("Try {id}"),
            steps: "1. Do it.\n2. Look.\n".into(),
            needs: None,
        }
    }

    /// Yuki runs the install and has j1; Mia has m1.
    fn two_people(tag: &str) -> (std::path::PathBuf, vilago_core::Humans) {
        let home = vilago_core::test_support::scratch(tag);
        let mut reg = vilago_core::Humans::default();
        let yuki = reg.add_human("yuki", "Yuki", "yuki@x");
        reg.add_instance(&yuki, "j1", 1, "j1@x");
        let mia = reg.add_human("mia", "Mia", "mia@x");
        reg.add_instance(&mia, "m1", 2, "m1@x");
        (home, reg)
    }

    fn tests_on_board(home: &std::path::Path) -> Vec<vilago_core::Row> {
        vilago_core::Tasks::open(home)
            .unwrap()
            .rows()
            .unwrap()
            .into_iter()
            .filter(|r| r.pointer.0.starts_with("live-check:"))
            .collect()
    }

    /// **A new check is one row for the founder, raised by the harness**
    /// (decisions 1 and 3): in Yuki's one-to-one with j1, addressed to and for
    /// him, "Test: …" with the steps as its note. Mia gets none.
    #[test]
    fn a_new_check_is_one_row_for_the_founder_raised_by_the_harness() {
        let (home, reg) = two_people("live-one-row");
        let (seat, now) = post_new(&home, &reg, &[check("a")]).unwrap().unwrap();
        assert_eq!(now, vec!["a".to_string()]);
        let j1 = vilago_core::InstanceKey::new("yuki", "j1");
        assert_eq!(Some(seat.clone()), reg.seat_of(&j1));
        let rows = tests_on_board(&home);
        assert_eq!(rows.len(), 1, "one row, for Yuki alone");
        let r = &rows[0];
        let yuki = vilago_core::HumanId("yuki".into());
        assert_eq!(r.poster, None, "raised by the harness");
        assert_eq!(
            r.addressee,
            vilago_core::Party::Human {
                human: yuki.clone()
            }
        );
        assert_eq!(
            r.for_whom,
            Some(vilago_core::ForWhom::Person {
                human: yuki,
                unattended: false,
                call_when_done: false
            })
        );
        assert_eq!(r.verb, vilago_core::Verb::Do);
        assert_eq!(r.pointer.0, "live-check:a");
        assert_eq!(r.title.as_deref(), Some("Test: Try a"));
        assert_eq!(
            r.ask_note.as_deref(),
            Some(
                "1. Do it.\n2. Look.\n\nTap Done if it worked. If it didn't, add a note saying \
                 what happened and leave it open. Delete it to skip."
            ),
            "the steps, then how to answer in the card's own words"
        );
        let on_seat = vilago_core::Tasks::open(&home)
            .unwrap()
            .board_for(&seat)
            .unwrap();
        assert!(
            on_seat.iter().any(|x| x.id == r.id),
            "on Yuki's one-to-one with j1"
        );
        assert!(posted(&home).load().ids.contains("a"));
    }

    /// **Once per install** (LLD step 4): a second boot posts nothing, and a
    /// check removed from the file and put back under its id is not posted
    /// again.
    #[test]
    fn a_check_is_posted_once() {
        let (home, reg) = two_people("live-once");
        post_new(&home, &reg, &[check("a")]).unwrap();
        assert_eq!(
            post_new(&home, &reg, &[check("a")]).unwrap().unwrap().1,
            Vec::<String>::new()
        );
        post_new(&home, &reg, &[]).unwrap();
        assert_eq!(
            post_new(&home, &reg, &[check("a"), check("b")])
                .unwrap()
                .unwrap()
                .1,
            vec!["b".to_string()]
        );
        assert_eq!(tests_on_board(&home).len(), 2);
    }

    /// **The board is the second record** (ruling 1): with
    /// `live-checks.json` unreadable, a check already on the board is
    /// recorded again and not raised twice.
    #[test]
    fn an_unreadable_record_posts_nothing_twice() {
        let (home, reg) = two_people("live-unreadable");
        post_new(&home, &reg, &[check("a")]).unwrap();
        std::fs::write(home.join("live-checks.json"), "not json").unwrap();
        assert_eq!(
            post_new(&home, &reg, &[check("a")]).unwrap().unwrap().1,
            Vec::<String>::new()
        );
        assert_eq!(tests_on_board(&home).len(), 1);
        assert!(posted(&home).load().ids.contains("a"), "recorded again");
    }

    /// **No founder, or a founder with no agent yet: nothing posted, nothing
    /// recorded** (ruling 3), so the checks come at a later boot.
    #[test]
    fn with_no_founder_or_no_agent_nothing_is_posted_or_recorded() {
        let home = vilago_core::test_support::scratch("live-nobody");
        let mut reg = vilago_core::Humans::default();
        assert!(post_new(&home, &reg, &[check("a")]).unwrap().is_none());
        let yuki = reg.add_human("yuki", "Yuki", "yuki@x");
        assert!(post_new(&home, &reg, &[check("a")]).unwrap().is_none());
        assert!(!home.join("live-checks.json").exists());
        assert!(tests_on_board(&home).is_empty());
        reg.add_instance(&yuki, "j1", 1, "j1@x");
        assert_eq!(
            post_new(&home, &reg, &[check("a")]).unwrap().unwrap().1,
            vec!["a".to_string()]
        );
    }
}

#[cfg(test)]
mod shown {
    use super::*;
    use crate::hermetic::Install;

    /// **Boot posts the checks**, after the cards (LLD step 3).
    #[test]
    fn boot_posts_the_live_checks() {
        assert!(include_str!("boot.rs")
            .contains("crate::live_checks::at_boot(Here::new(home, accts, st)).await"));
    }

    /// **A new check reaches the founder's card** (LLD test "Hermetic"):
    /// the row is in the facts on the card in Yuki's one-to-one with his first
    /// agent, and a second boot shows nothing new.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_check_reaches_the_founders_card() {
        let i = Install::new("live-checks", &[("yuki", &["vl1"])]).await;
        let checks = vec![Check {
            id: "t1".into(),
            title: "Close a row an agent asked for".into(),
            steps: "1. Tap Done.\n".into(),
            needs: None,
        }];
        assert_eq!(
            show_new(Here::new(&i.home, &i.accounts, &i.st), &checks)
                .await
                .unwrap(),
            vec!["t1".to_string()]
        );
        let key = i.agent("vl1").0.key();
        let seat = i.st.registry.seat_of(&key).unwrap();
        let card = crate::board::cards(&i.home).load().by_conv[&seat.slug()].clone();
        let raw = i.accounts[&card.account]
            .get_webxdc_status_updates(
                deltachat::message::MsgId::new(card.msg),
                deltachat::webxdc::StatusUpdateSerial::new(0),
            )
            .await
            .unwrap();
        assert!(
            raw.contains("Test: Close a row an agent asked for"),
            "{raw}"
        );
        assert!(show_new(Here::new(&i.home, &i.accounts, &i.st), &checks)
            .await
            .unwrap()
            .is_empty());
    }
}
