//! **A person's message walks the room exactly once, and everybody accounts for
//! themselves.**
//!
//! The first case `#1` asks for, and the one this harness has broken in four
//! different ways in a week: marks placed twice or not at all, an agent unable
//! to see its predecessor and answering the same question again, a wake that
//! woke nobody, and rows created and never worked. Every one of them was found
//! by a person reading a chat while 400-odd unit tests stayed green.
//!
//! Gated on `VILAGO_RIG_HOME`, and it never provisions -- see `rig`.
//!
//! **What this is sensitive to**, so the next person can check it still works.
//! It goes red if an agent takes no turn at all (the walk stalls), if one takes
//! two (exactly-once broken), or if nothing reaches the room. It is NOT
//! sensitive to which agent answers, how long anything takes, or what any of
//! them say: those are the model's business and a test that pinned them would
//! be red every other run for the wrong reason.

mod rig;

use rig::Rig;
use std::time::Duration;

#[test]
#[ignore = "live: needs VILAGO_RIG_HOME"]
fn a_message_walks_every_agent_exactly_once() {
    let room = std::env::var("VILAGO_RIG_ROOM").unwrap_or_else(|_| "main".into());
    let rig = Rig::start(&room);
    // **The operator's agents, not every agent on the install.** Once a home
    // has a second person, a walk in this room offers the floor only to agents
    // whose own person is in it -- ADR 0001 §5 -- and `rig.agents()` would
    // include one that is in a different room entirely. MEASURED: waiting for
    // it burns the whole deadline and reports a hang.
    let agents = rig.agents_of(&rig.operator());
    assert!(!agents.is_empty(), "this home has no agents");

    // Something that needs no work and has one obvious answer, so the round is
    // short and cheap. What is asserted is the SHAPE of the walk, not the reply.
    let since = rig.says("rig check: please just say you are here").unwrap();
    let want: Vec<&str> = agents.iter().map(String::as_str).collect();
    let walk = rig
        .settle_these(&room, since, &want, Duration::from_secs(300))
        .unwrap_or_else(|e| {
            panic!(
                "{e}\n\n--- harness log ---\n{}",
                rig::log_tail(&rig.home, 40)
            )
        });

    // **Exactly once per agent.** Copies of one message arrive on several
    // accounts minutes apart, so the claim that stops a second turn is the
    // thing most likely to break, and it broke once already when a deploy
    // landed inside the delivery window.
    //
    // Counted as TURNS, not as "accounted for": an agent that passes leaves a
    // reaction and no outcome, and two reactions would not be two turns.
    let mut twice: Vec<&str> = Vec::new();
    for a in &agents {
        let turns = walk
            .iter()
            .filter(|e| {
                matches!(&e.kind,
                    vilago_core::EventKind::TurnOutcome { instance, .. } if &instance.agent.0 == a)
            })
            .count();
        if turns > 1 {
            twice.push(a);
        }
    }
    rig_assert!(
        rig,
        twice.is_empty(),
        "these agents took two turns: {twice:?}"
    );

    // **And everybody was reached.** Answering and passing both count: the 😶
    // exists so that "nothing to add" and "never asked" are different facts,
    // and a walk that skips an agent entirely is the bug, not a quiet one.
    let mut once = rig.accounted_for_in(&room, since);
    once.sort();
    let mut expected = agents.clone();
    expected.sort();
    rig_assert!(
        rig,
        once == expected,
        "the walk did not reach everybody: accounted for {once:?}, agents {expected:?}"
    );

    // **Somebody answered.** All-pass is a legal round and has been a real bug:
    // a room of four produced one joke, then none at all, because a pass read
    // as "not mine". A rig check addressed to the room should not be silent.
    //
    // **Messages, not `is_conversation`.** That predicate is also true for a
    // `Fired` event, which the scheduler writes before it walks — so a check
    // counting it would pass on a walk that produced a fired job and no replies
    // at all, which is exactly the silence this exists to catch.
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

    eprintln!("rig: {} agents accounted for, {said} replies", once.len());
}
