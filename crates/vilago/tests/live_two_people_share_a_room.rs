//! **Two people in one room, and the ring offers to both their agents.**
//!
//! #117 replaced the harness's own idea of who is in a conversation with
//! `get_chat_contacts` — one reading per turn, behind `RoomView`. The thing
//! that reading is FOR is a room whose members are not all one person's, and
//! until there was a second simulated human there was no way to build one.
//!
//! It also drives #119, which is the provider decision the design records as
//! D4: *an agent runs on its own person's provider if they have one, and on the
//! install's if they do not.* Sam has no `h/sam/providers.toml`, so Sam's agent
//! answering here is the install's subscription paying for a turn that is not
//! the operator's. Both halves are asserted: that Sam has no provider file, so
//! this cannot quietly become a test of something else the day somebody gives
//! Sam a key; and that the harness itself attributes the turn to the install.
//!
//! **What this is sensitive to.** It goes red if either person's agent is
//! skipped, if an agent takes two turns, if nobody answers, or if Sam turns out
//! to have their own provider after all. It is NOT sensitive to which agent
//! answers first, what any of them say, or how long delivery takes.
//!
//! Gated on `VILAGO_RIG_HOME`, and it never provisions -- see `rig`.

mod rig;

use rig::{Home, Wanted};
use std::time::Duration;

const ROOM: &str = "both";
const SAM: &str = "Sam";

#[test]
#[ignore = "live: needs VILAGO_RIG_HOME, a home with a second person"]
fn a_room_with_two_people_reaches_both_their_agents() {
    let home = Home::claim();
    home.needs(&[SAM], &[]);
    let sam_id = home
        .id_of(SAM)
        .unwrap_or_else(|| panic!("{SAM} is not on this home"));

    let operator = home.operator();
    let theirs = home
        .agent_of(&operator)
        .unwrap_or_else(|| panic!("{operator} has no agent on this home"));
    let sams = home
        .agent_of(&sam_id)
        .unwrap_or_else(|| panic!("{sam_id} has no agent on this home"));

    home.needs(
        &[],
        &[Wanted {
            name: ROOM,
            // The operator opens it, so they are in it; everybody else is named.
            by: None,
            with: vec![sam_id.clone(), theirs.clone(), sams.clone()],
        }],
    );

    // **D4's precondition.** Sam has no provider of their own, so whatever
    // their agent runs on came from the install. If this file appears, the
    // fallback is not what is being exercised and the assertion below would
    // pass for the wrong reason.
    let sams_own = home.path.join("h").join(&sam_id).join("providers.toml");
    assert!(
        !sams_own.exists(),
        "{} exists, so Sam's agent has a provider of its own and this test is \
         no longer measuring D4",
        sams_own.display()
    );

    let rig = home.run(ROOM);

    // **And D4 itself, in the harness's own words.** `run` prints whose
    // subscription each agent will spend before it listens -- *"automatic is
    // not the same as invisible: the failure that matters is the quiet one,
    // where somebody's agents spend the operator's for a month and the first
    // sign is a rate limit nobody can attribute."* That line is the only place
    // `Chosen::paid_by` is observable from outside the process.
    //
    // Matching a printed sentence is normally how a live test goes quietly
    // green; here it fails LOUDLY if the wording moves, which is the safe
    // direction, and the alternative is not observing the attribution at all.
    let log = rig.log();
    let attributed = log
        .lines()
        .find(|l| l.contains(&format!("{sam_id}/{sams}")) && l.contains("runs on"))
        .unwrap_or("")
        .to_string();
    rig_assert!(
        rig,
        attributed.contains("the install's provider"),
        "the harness did not say the install pays for {sam_id}/{sams}: {attributed:?}"
    );
    let since = rig.says("rig check: please just say you are here").unwrap();

    // Both, by name. `settle` would wait for every agent on the install, which
    // includes any that are in neither room.
    let walk = rig
        .settle_these(
            ROOM,
            since,
            &[theirs.as_str(), sams.as_str()],
            Duration::from_secs(300),
        )
        .unwrap_or_else(|e| {
            panic!(
                "{e}\n\n--- harness log ---\n{}",
                rig::log_tail(&rig.home, 40)
            )
        });

    // **Exactly once each**, counted as turns. Copies of one message arrive on
    // several accounts minutes apart, so the claim that stops a second turn is
    // the thing most likely to break, and a room spanning two people is a
    // wider spread of arrival times than any room that existed before.
    for who in [&theirs, &sams] {
        let turns = walk
            .iter()
            .filter(|e| {
                matches!(&e.kind,
                    vilago_core::EventKind::TurnOutcome { instance, .. }
                        if &instance.agent.0 == who)
            })
            .count();
        rig_assert!(rig, turns <= 1, "{who} took {turns} turns in one walk");
    }

    // **And somebody actually answered.** All-pass is a legal round and has
    // been a real bug: a room of four produced one joke, then none at all,
    // because a pass read as "not mine". Without this, a walk in which both
    // agents shrugged would satisfy everything above.
    let said = walk
        .iter()
        .filter(|e| match &e.kind {
            vilago_core::EventKind::Said { .. } => true,
            vilago_core::EventKind::TurnOutcome { reply, .. } => {
                reply.as_deref().is_some_and(|r| !r.trim().is_empty())
            }
            _ => false,
        })
        .count();
    rig_assert!(rig, said > 0, "nobody said anything: {} events", walk.len());

    eprintln!("rig: {theirs} and {sams} both took a turn, {said} replies");
}
