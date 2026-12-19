//! **An agent is refused a room its own person is not in, on a real install.**
//!
//! ADR 0001 §5: *every agent's memory derives only from rooms its human was
//! in*. #123 built the check; this drives it against real accounts, real
//! delivery and a real model.
//!
//! **The rule is vacuous with one person, and so is every test of it that has
//! existed until now.** `its_human_is_here` returns `Some(true)` immediately
//! when the registry holds fewer than two humans, which is every install in
//! production today, so the unit tests construct a registry by hand and the
//! live suite never exercised the path at all. Two simulated people is the
//! whole enabler -- `vilago admit --dev`, then `vilago room --as` to build a
//! room holding an agent and not its person.
//!
//! **What this is sensitive to.** It goes red if the refused agent speaks, if
//! it takes a turn, if the refusal is not recorded, or if the agent whose
//! person IS in the room fails to answer. It is NOT sensitive to the wording of
//! the refusal, to who answers first, or to how long delivery takes.
//!
//! **The positive control is in the same room**, deliberately. A test that only
//! checked "the operator's agent said nothing" would pass just as well against
//! a harness that was not running, a room nobody could post to, or a provider
//! that refused every call. The second person's agent answering in that same
//! room, in that same walk, is what makes the silence mean something.
//!
//! Gated on `VILAGO_RIG_HOME`, and it never provisions -- see `rig`.

mod rig;

use rig::{Home, Wanted};
use std::time::Duration;

/// The room this test needs. A name that says what is odd about it, because a
/// person looking at the rig home in Delta Chat should not have to guess.
const ROOM: &str = "sam-only";

/// The second simulated person. Admitted once per home and kept -- admission
/// spends two chatmail accounts, and `reset_episode` keeps `state.json` for
/// exactly that reason.
const SAM: &str = "Sam";

#[test]
#[ignore = "live: needs VILAGO_RIG_HOME, a home with a second person"]
fn an_agent_does_not_read_a_room_its_person_is_not_in() {
    let home = Home::claim();

    // **The person first, on their own.** The room's member list names their
    // agent, and that agent does not exist until they have been admitted, so a
    // single check could not print a runnable command for both. Setting a home
    // up is two steps rather than one, and each says exactly what to run.
    home.needs(&[SAM], &[]);
    let sam_id = home
        .id_of(SAM)
        .unwrap_or_else(|| panic!("{SAM} is not on this home"));

    let operator = home.operator();
    // Read off `state.json`, never spelled out: a serial is derived from its
    // person's name, so it is `r1` on one home and `d1` on another, and a
    // hardcoded one would be a test that works only on the machine it was
    // written on.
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
            by: Some(sam_id.as_str()),
            // Sam opens it, so Sam is in it. The operator's agent is in it and
            // the operator is NOT -- the only shape in which the rule is not
            // vacuous. Sam's own agent is the positive control.
            with: vec![theirs.clone(), sams.clone()],
        }],
    );

    let rig = home.run(ROOM);
    let since = rig
        .says_in(
            ROOM,
            Some(sam_id.as_str()),
            "rig check: please just say you are here",
        )
        .unwrap();

    // Only Sam's agent is waited for. The refused one never accounts for
    // itself -- it did not read the message, so it has no turn to leave an
    // outcome from -- and waiting for it would burn the deadline on the very
    // rule under test and report it as a hang.
    rig.settle_these(ROOM, since, &[sams.as_str()], Duration::from_secs(300))
        .unwrap_or_else(|e| {
            panic!(
                "{e}\n\n--- harness log ---\n{}",
                rig::log_tail(&rig.home, 40)
            )
        });

    // **The refused agent is silent.** Said AND took no turn: a reaction is
    // placed by an agent that read the message and passed, which is a
    // different thing from one that never read it, and both would be wrong
    // here.
    let spoke = rig.spoke_in(ROOM, since);
    rig_assert!(
        rig,
        !spoke.contains(&theirs),
        "{theirs} spoke in a room {operator} is not in: {spoke:?}"
    );
    // **And the positive control spoke.** `settle_these` counts a failed turn
    // as accounted for, so it alone passed with no agent able to answer:
    // MEASURED 2026-10-01, in 3.3 s, with the provider answering every call
    // 401 Unauthorized.
    rig_assert!(
        rig,
        spoke.contains(&sams),
        "{sams}, whose person is here, did not speak: {spoke:?}"
    );
    let turns = rig.accounted_for_in(ROOM, since);
    rig_assert!(
        rig,
        !turns.contains(&theirs),
        "{theirs} took a turn in a room {operator} is not in: {turns:?}"
    );

    // **And the refusal is recorded** -- ADR 0001 §9. A refusal that goes
    // somewhere that is not the timeline is, from every log on the box,
    // indistinguishable from the event vanishing.
    //
    // Matched on the instance key, which is an identifier, and on the reason
    // being present rather than on what it says. A test that grepped the
    // sentence would go quietly green the day somebody rephrased it, which is
    // the failure the log contract exists to make expensive.
    let decisions = rig.decisions_in(ROOM, since);
    let refusal = decisions
        .iter()
        .find(|(what, _)| what.contains(&theirs) && what.contains("did not read"));
    rig_assert!(
        rig,
        refusal.is_some(),
        "nothing recorded why {theirs} stayed out: decisions were {decisions:?}"
    );
    rig_assert!(
        rig,
        refusal.is_some_and(|(_, why)| !why.trim().is_empty()),
        "{theirs} was refused with no reason given"
    );

    // **The positive control, last**, so its failure is reported as itself
    // rather than as a mysterious extra assertion inside the refusal.
    let said = rig
        .events_in(ROOM)
        .into_iter()
        .filter(|e| e.seq > since)
        .filter(|e| match &e.kind {
            vilago_core::EventKind::Said { .. } => true,
            vilago_core::EventKind::TurnOutcome { reply, .. } => {
                reply.as_deref().is_some_and(|r| !r.trim().is_empty())
            }
            _ => false,
        })
        .count();
    rig_assert!(
        rig,
        said > 0,
        "nobody answered at all, so the silence of {theirs} proves nothing"
    );

    eprintln!("rig: {sams} answered, {theirs} was refused and it was recorded");
}
