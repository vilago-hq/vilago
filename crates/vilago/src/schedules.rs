use crate::accounts::AccountMap;
use crate::dc::ChatId;
use crate::dc::Context;
use crate::reading::addressed;
use crate::reviews::say_in_room;
use crate::ring::walk_the_room;
use crate::ring::Walk;
use crate::ring::WalkResult;
use crate::rooms::reach_conv;
use crate::state::State;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use vilago_core::Actor;
use vilago_core::EventKind;
use vilago_core::Rung;
use vilago_core::Timeline;
use vilago_home::here::Here;

/// The member account a fired job runs on.
///
/// The schedule belongs to the owner, and the walk needs an account that is in
/// the room to open it on. The chosen account is only the OBSERVER: each
/// candidate is handed to its own account by `find_by_grpid` inside the walk,
/// which is the existing rule that a `ChatId` is never carried between
/// accounts.
///
/// **A job an agent set on a work turn runs on that agent's account and no
/// other** (#1372; [`vilago_core::Schedule::agent`]): `None` when it is not
/// in the job's chat, rather than another of its person's agents taking up
/// what was set for it.
pub(crate) async fn schedule_fire_account(
    accounts: &AccountMap,
    humans: &vilago_core::Humans,
    s: &vilago_core::Schedule,
) -> Option<(vilago_core::Instance, Context, ChatId)> {
    let its = |inst: &&vilago_core::Instance| s.agent.as_ref().is_none_or(|a| inst.key() == *a);
    for inst in humans.instances_of(&s.created_by).into_iter().filter(its) {
        let Some(ctx) = accounts.get(&inst.account).cloned() else {
            continue;
        };
        if let Ok(Some(chat_id)) = reach_conv(&ctx, humans, &s.conv).await {
            return Some((inst.clone(), ctx, chat_id));
        }
    }
    None
}

/// **Whom a fired job's turns answer** (#900; #937): its creator, for their
/// own agents, and nobody for an agent whose person did not set it -- nor
/// for any, when their envoy set it (#971 M5; Yuki, 2026-10-23).
pub(crate) fn fired_as(
    s: &vilago_core::Schedule,
    inst: &vilago_core::Instance,
) -> crate::ring::Asker {
    // **A visitor's job is theirs** (#971 PR 4b), on every agent.
    if let Some(v) = &s.visitor {
        return crate::ring::Asker::Visitor {
            asked_by: v.clone(),
            turn: vilago_core::TurnId::scheduled(&s.id, vilago_core::now()),
        };
    }
    if s.created_by == inst.key().human && s.envoy.is_none() {
        crate::ring::Asker::Scheduled {
            by: s.created_by.clone(),
            turn: vilago_core::TurnId::scheduled(&s.id, vilago_core::now()),
        }
    } else {
        crate::ring::Asker::System
    }
}

/// Run a fired job: the timeline event, then the same walk a message runs.
pub(crate) async fn fire_scheduled(
    home: &Path,
    accounts: &AccountMap,
    st: &State,
    s: &vilago_core::Schedule,
    inst: &vilago_core::Instance,
    ctx: &Context,
    chat_id: ChatId,
) -> Result<()> {
    // **A quiet job runs as a turn of its own** (#1933), not through the
    // room: see `crate::quiet`. It asks what follows itself.
    if s.quiet {
        return crate::quiet::fire_quiet(home, accounts, st, s, inst, ctx, chat_id).await;
    }
    // **No people there, no fire** (Yuki, 2026-10-27: "Once no-humans are in
    // a chat, we should stop jobs"): nothing it says there reaches a person.
    // **Nor a visitor's job with no envoy to answer it** (#971 PR 4b).
    // Said as a refused fire is, to its creator in their own one-to-one,
    // since nobody in the room would read it. `fire_due` asks first, before
    // the slot is spent; this is for every other caller.
    if let Some(why) = not_fired_because(home, ctx, chat_id, &st.registry, inst, s).await {
        return undelivered(Here::new(home, accounts, st), s, &why, true).await;
    }
    let timeline = Timeline::open(home, &s.conv)?;
    // **The prompt is a fact about the room before anything runs.** A later
    // reader — human or agent — can see why the room spoke.
    timeline.append(
        Actor::Harness,
        None,
        EventKind::Fired {
            schedule: s.id.clone(),
            prompt: s.prompt.clone(),
        },
    )?;
    let chat = crate::dc::chat(ctx, chat_id).await?;
    let walk = Walk {
        agent: ctx,
        inst,
        conv: &s.conv,
        chat_id,
        timeline: &timeline,
        chat,
        rfc724: None,
        sender: "the room".into(),
        sender_human: None,
        // **True, and the ring refuses without it.** `Ring::plan` opens with an
        // unknown-sender refusal, and a fired job satisfies neither of the
        // message path's two conditions — no sender, no author — so a plan
        // built the natural way offers to nobody and the schedule looks
        // healthy and does nothing.
        sender_known: true,
        author: None,
        quoted: None,
        exchange: None,
        visitor: None,
        text: s.prompt.clone(),
        named: addressed(&s.prompt, &st.registry),
        person_earlier: false,
        // No sender to resolve, and the natural construction is actively
        // wrong: `human_for(None, "")` is `None`, so a fired job would resolve
        // to `Other("")` and an OwnerOnly refusal would name a blank. System is
        // what `Registry::call` renders as "a scheduled action".
        //
        // **Except a job set in its creator's own one-to-one with this agent**
        // (#900), which runs as them: their mail and calendar are theirs to
        // have read on a schedule.
        //
        // **And in a group, since #937** (Yuki, 2026-10-09, "Run fully as
        // me"): a job its creator set anywhere runs as them, for their own
        // agents. `System` is left for a job held by an agent whose person
        // did not set it.
        asker: fired_as(s, inst),
        schedule: Some(s.id.clone()),
        claim: None,
    };
    match walk_the_room(home, accounts, std::sync::Arc::new(st.clone()), walk).await? {
        WalkResult::Offered => Ok(()),
        WalkResult::Refused(why) => {
            undelivered(Here::new(home, accounts, st), s, &why, false).await
        }
    }
}

/// **A fire that didn't run, said**: in the room, or in its creator's own
/// one-to-one when `in_their_chat` -- nobody in the room would read it.
pub(crate) async fn undelivered(
    at: Here<'_>,
    s: &vilago_core::Schedule,
    why: &str,
    in_their_chat: bool,
) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    if s.recurring {
        // **A recurring job has a next slot, so it is not missed — but it is
        // not silent either.** The walk refuses a fire only in a silent room
        // (#971 §1; Yuki, 2026-10-10: otherwise a scheduled job always runs,
        // whatever the room's bounds say), and a room with nobody but agents
        // in it isn't fired into (Yuki, 2026-10-27), while `list_schedules`
        // shows the job healthy and firing. Said ONCE per run of refusals:
        // the next `Fired` spends the notice, and saying it every slot would
        // be a message every five minutes for ever.
        if refusal_is_said(home, s)? {
            say_undelivered(Here::new(home, accounts, st), s, why, true, in_their_chat).await?;
            vilago_core::Schedules::open(home)?.refused(&s.id, vilago_core::now())?;
        }
    } else {
        // A one-shot has no next slot, and a reminder that exists nowhere a
        // person will look is the failure this is for.
        vilago_core::Schedules::open(home)?.missed(&s.id, vilago_core::now(), why)?;
        say_undelivered(Here::new(home, accounts, st), s, why, false, in_their_chat).await?;
    }
    Ok(())
}

/// **Whether a refused fire of a recurring job is said**: once per run of
/// refusals (`told_refused`), and **not for a job deleted while this run was
/// on its way** (#965) -- its person said it is over, and "It will try again
/// at its next time" would be untrue. The run they were told finishes is this
/// one.
fn refusal_is_said(home: &Path, s: &vilago_core::Schedule) -> Result<bool> {
    let live = vilago_core::Schedules::open(home)?
        .live(vilago_core::now())?
        .iter()
        .any(|x| x.id == s.id);
    if !live {
        println!(
            "vilago: {} was deleted during its run; its refusal is not said",
            s.id.0
        );
    }
    Ok(live && !s.told_refused)
}

/// A schedule that was due and did not run is said in the room.
///
/// The design's ruling (owner, 2026-09-19): a chat message from a member agent,
/// recorded as a delivery. It is the one shape that reaches the person, and the
/// message says the harness could not run it rather than claiming the reminder
/// as the agent's own.
///
/// **Any agent of the owner can carry it.** If none is in the bound room,
/// `say_in_room` falls back to that agent's own chat with the owner — so the
/// notice reaches them instead of a `return Ok(())` that reported success
/// having sent nothing.
pub(crate) async fn say_undelivered(
    at: Here<'_>,
    s: &vilago_core::Schedule,
    why: &str,
    keep_trying: bool,
    in_their_chat: bool,
) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let inst = match schedule_fire_account(accounts, &st.registry, s).await {
        Some((inst, _, _)) => inst,
        None => st
            .registry
            .instances_of(&s.created_by)
            .first()
            .map(|i| (*i).clone())
            .with_context(|| format!("{} has no agent to carry the notice", s.created_by.0))?,
    };
    let text = undelivered_text(home, s, why, keep_trying);
    // **Or straight to its creator, from a room with nobody but agents in
    // it** (Yuki, 2026-10-27): nobody there would read it.
    let in_the_room = if in_their_chat {
        Err(None)
    } else {
        say_in_room(accounts, st, &s.conv, &inst.agent, &text)
            .await
            .map(|_| ())
            .map_err(Some)
    };
    // **Whose it is, for a visitor's** (the review of 4b-3, M3): it reads as
    // its envoy's person's everywhere else.
    let text = match &s.visitor {
        Some(v) => text.replacen(
            "did not run]",
            &format!(
                "did not run]\n{} asked for it; your envoy set it up.",
                v.shown()
            ),
            1,
        ),
        None => text,
    };
    if let Err(e) = in_the_room {
        if let Some(e) = e.filter(|e| !crate::floor::is_silent(e)) {
            return Err(e);
        }
        // **A silent room can't be told** (#971 §1): the job's creator is, in
        // their own one-to-one, so a reminder that didn't run is still seen.
        let speaker = st
            .registry
            .first_agent_of(&s.created_by)
            .with_context(|| format!("{} has no agent to carry the notice", s.created_by.0))?;
        let ctx = accounts
            .get(&speaker.account)
            .with_context(|| format!("{}'s account is not open", speaker.key()))?;
        crate::questions::post_question(ctx, &st.registry, &speaker.key(), &text).await?;
    }
    Timeline::open(home, &s.conv)?.append(
        Actor::Harness,
        None,
        EventKind::Delivery {
            to: s.created_by.0.clone(),
            rung: Rung::Read,
            summary: format!("scheduled job {} did not run", s.id.0),
        },
    )?;
    Ok(())
}

/// **What a fire that didn't run says**: a recurring job will try again; a
/// one-shot was set for a time, on its owner's clock; an unreadable row was
/// a recurring job.
fn undelivered_text(
    home: &Path,
    s: &vilago_core::Schedule,
    why: &str,
    keep_trying: bool,
) -> String {
    if keep_trying {
        // Its timing's words when its person set one on the Board (#1045).
        let set_for = s
            .timing
            .as_ref()
            .map_or_else(|| s.cron.clone(), |t| t.said());
        format!(
            "[scheduled job {} did not run]\nIt is set for {set_for:?} and the room could not \
             take it: {why}.\nIt will try again at its next time. It would have asked: {}",
            s.id.0, s.prompt
        )
    } else if let Some(fire) = s.fire_at {
        format!(
            "[scheduled job {} did not run]\nIt was set for {} and {why}.\nIt would have \
             asked: {}",
            s.id.0,
            // On the owner's clock, which is the one they set it on (#825).
            vilago_core::Zones::open(home)
                .wall_of(&s.created_by)
                .rfc3339(fire),
            s.prompt
        )
    } else {
        // A recurring row with no `fire_at`: the unreadable-expression case,
        // where "set for a time that has passed" would say nothing true.
        format!(
            "[scheduled job {} did not run]\nIt was a recurring job ({:?}) and {why}.\nIt \
             would have asked: {}",
            s.id.0, s.cron, s.prompt
        )
    }
}

/// One-shots whose time passed while the harness was down.
///
/// A recurring job needs nothing here: its cursor skips the missed slots. A
/// one-shot has no next slot, so it is folded out with a `Missed` act and said
/// in the room — silently deleting somebody's 3pm reminder because the harness
/// was down at 3pm is the thing n-way's design says has to be visible.
pub(crate) async fn reap_missed_schedules(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let now = vilago_core::now();
    let store = vilago_core::Schedules::open(home)?;
    for s in store.live(now)? {
        if s.recurring || s.fire_at.is_none_or(|fire| fire > now) {
            continue;
        }
        let why = "the harness was down at that time";
        // **Per row, not fatal.** One row that cannot be written must not stop
        // the reap for every other one-shot in the store.
        if let Err(e) = store.missed(&s.id, now, why) {
            eprintln!("vilago: could not record that {} was missed: {e:#}", s.id.0);
            continue;
        }
        println!(
            "vilago: scheduled job {} was missed at {}",
            s.id.0,
            s.fire_at
                // The operator's log, so the operator's clock -- the room is told
                // on the owner's, in `say_undelivered`.
                .map(|t| vilago_core::Wall::Machine.rfc3339(t))
                .unwrap_or_default()
        );
        if let Err(e) = say_undelivered(Here::new(home, accounts, st), &s, why, false, false).await
        {
            eprintln!("vilago: could not say that {} was missed: {e:#}", s.id.0);
        }
    }
    Ok(())
}

/// **How often the board is swept for rows nothing is going to reach.**
///
/// Not every housekeeping tick. `Tasks::all` folds every transition ever
/// written -- the live store is around 195 rows and nothing prunes it -- so
/// this is `O(transitions)` for ever and doing it twice a minute buys nothing:
/// the failure it catches (#61) took twenty-five minutes to matter and nobody
/// noticed until they were asked. Ten minutes is well inside that and is a
/// twentieth of the work.
pub(crate) const SWEEP_EVERY_SECS: u64 = 600;

/// **Why a job isn't fired into its room now** (Yuki, 2026-10-27; #971 PR
/// 4b), from who is in it: nobody but the install's agents, or -- for a
/// visitor's job -- no envoy to answer it: one whose own group is another
/// takes no turns there (`envoy_group::takes_turns_here`; deploy's review
/// of #1295). `None` when it fires. `me` is the account that read the
/// room, which is in it, and `grpid` the room's.
pub(crate) fn why_not_fired(
    home: &Path,
    members: &[crate::rooms::Member],
    registry: &vilago_core::Humans,
    me: &vilago_core::Instance,
    grpid: &str,
    s: &vilago_core::Schedule,
    room: &str,
) -> Option<String> {
    if !crate::rooms::a_person_among(members, registry) {
        return Some(format!("nobody but agents is in {room} now"));
    }
    let answers = |i: &vilago_core::Instance| {
        registry.is_envoy(&i.key())
            && crate::envoy_group::takes_turns_here(home, registry, i, me, grpid, members)
    };
    let envoy_here = answers(me)
        || members.iter().any(|m| {
            registry
                .instance_by_key(m.key.as_deref())
                .is_some_and(answers)
        });
    (s.visitor.is_some() && !envoy_here)
        .then(|| format!("no envoy works in {room} now, and only an envoy answers a visitor's job"))
}

/// [`why_not_fired`], read from the fire's own account. A room it can't
/// read fires as before.
pub(crate) async fn not_fired_because(
    home: &Path,
    ctx: &Context,
    chat_id: ChatId,
    registry: &vilago_core::Humans,
    me: &vilago_core::Instance,
    s: &vilago_core::Schedule,
) -> Option<String> {
    let members = crate::rooms::members_of_chat(ctx, chat_id).await?;
    let (name, grpid) = crate::dc::chat(ctx, chat_id)
        .await
        .map(|c| (c.get_name().to_string(), c.grpid.clone()))
        .unwrap_or_default();
    let room = vilago_core::text::one_line(&name, vilago_core::invites::MAX_NAME_CHARS);
    why_not_fired(home, &members, registry, me, &grpid, s, &room)
}

#[cfg(test)]
mod a_refused_fire {
    use super::*;

    /// **A refusal is said once per run, and never for a job deleted during
    /// its run** (#965): "It will try again at its next time" would be untrue.
    #[test]
    fn is_said_once_and_not_for_a_deleted_job() {
        let home = vilago_core::test_support::scratch("refusal-said");
        let store = vilago_core::Schedules::open(&home).unwrap();
        let yuki = vilago_core::HumanId("yuki".into());
        let s = store
            .create(
                vilago_core::ConvId("c".into()),
                "0 9 * * *".into(),
                "p".into(),
                true,
                yuki.clone(),
                None,
                None,
                false,
                1,
            )
            .unwrap();
        assert!(refusal_is_said(&home, &s).unwrap(), "live, not yet told");
        let told = vilago_core::Schedule {
            told_refused: true,
            ..s.clone()
        };
        assert!(!refusal_is_said(&home, &told).unwrap(), "told already");
        store.delete_by(&s.id, 2, &yuki).unwrap();
        assert!(
            !refusal_is_said(&home, &s).unwrap(),
            "deleted during its run"
        );
    }

    /// **A timed job's notice says its timing** (#1045), not the cron it
    /// replaced; a cron job's says its cron, as before.
    #[test]
    fn a_timed_jobs_notice_says_its_timing() {
        let home = vilago_core::test_support::scratch("notice-timing");
        let s = vilago_core::Schedules::open(&home)
            .unwrap()
            .create(
                vilago_core::ConvId("c".into()),
                "0 9 * * *".into(),
                "p".into(),
                true,
                vilago_core::HumanId("yuki".into()),
                None,
                None,
                false,
                1,
            )
            .unwrap();
        let said = undelivered_text(&home, &s, "nobody is here", true);
        assert!(said.contains("It is set for \"0 9 * * *\""), "{said}");
        let timed = vilago_core::Schedule {
            timing: Some(vilago_core::Timing::Hourly {
                every_min: 60,
                between: None,
                until: None,
            }),
            ..s
        };
        let said = undelivered_text(&home, &timed, "nobody is here", true);
        assert!(said.contains("It is set for \"Every hour\""), "{said}");
    }

    /// **A job isn't fired where nobody would read it, nor a visitor's
    /// where no envoy would answer it** (Yuki, 2026-10-27; the review of
    /// 4b-3, M1): Yuki's job fires with Yuki there; with only agents, neither
    /// does; Ann's fires with e1 there, whoever read the room, and not with
    /// only j1.
    #[test]
    fn why_a_job_isnt_fired() {
        use crate::dc::ContactId;
        let r = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .key("A0A0A0")
            .agent("j1")
            .key("D1D1D1")
            .agent("e1")
            .key("E1E1E1")
            .build();
        let mut r = r;
        for i in r.instances.iter_mut().filter(|i| i.agent.0 == "e1") {
            i.kind = vilago_core::AgentKind::Envoy;
        }
        let m = |id: u32, addr: &str, key: &str| crate::rooms::Member {
            id: ContactId::new(id),
            addr: addr.into(),
            key: Some(key.into()),
        };
        let inst = |a: &str| r.instances.iter().find(|i| i.agent.0 == a).unwrap().clone();
        let (j1, e1) = (inst("j1"), inst("e1"));
        let home = vilago_core::test_support::scratch("why-fired");
        let store = vilago_core::Schedules::open(&home).unwrap();
        let yukis = store
            .create(
                vilago_core::ConvId("g".into()),
                "0 9 * * *".into(),
                "yuki's".into(),
                true,
                vilago_core::HumanId("yuki".into()),
                None,
                None,
                false,
                1,
            )
            .unwrap();
        let anns = store
            .create_for_a_visitor(
                vilago_core::ConvId("g".into()),
                "0 9 * * *".into(),
                "ann's".into(),
                true,
                vilago_core::HumanId("yuki".into()),
                None,
                None,
                e1.key(),
                vilago_core::AskedBy {
                    key: "AAAA1111".into(),
                    name: "Ann".into(),
                },
                1,
            )
            .unwrap();
        let (me_j1, yuki, e1m) = (
            m(1, "j1@x", "D1D1D1"),
            m(10, "yuki@x", "A0A0A0"),
            m(11, "e1@x", "E1E1E1"),
        );
        let with_yuki = [me_j1.clone(), yuki.clone(), e1m.clone()];
        assert_eq!(
            why_not_fired(&home, &with_yuki, &r, &j1, "g", &yukis, "Plants"),
            None
        );
        assert_eq!(
            why_not_fired(&home, &with_yuki, &r, &j1, "g", &anns, "Plants"),
            None,
            "e1 is here"
        );
        let agents = [me_j1.clone(), e1m.clone()];
        for job in [&yukis, &anns] {
            let why = why_not_fired(&home, &agents, &r, &j1, "g", job, "Plants").expect("nobody");
            assert!(why.contains("nobody but agents is in Plants"), "{why}");
        }
        let no_envoy = [me_j1.clone(), yuki.clone()];
        assert_eq!(
            why_not_fired(&home, &no_envoy, &r, &j1, "g", &yukis, "Plants"),
            None
        );
        let why = why_not_fired(&home, &no_envoy, &r, &j1, "g", &anns, "Plants").expect("no envoy");
        assert!(why.contains("no envoy"), "{why}");
        // **Not an envoy whose own group is another** (deploy's review of
        // #1295): with Ann there too, e1 takes no turns in "g", so her job
        // isn't fired, and Yuki's is.
        assert!(crate::envoy_group::claim(&home, &e1.key(), "other").unwrap());
        let elsewhere = [
            me_j1.clone(),
            yuki.clone(),
            e1m.clone(),
            m(12, "ann@x", "AAAA1111"),
        ];
        assert_eq!(
            why_not_fired(&home, &elsewhere, &r, &j1, "g", &yukis, "Plants"),
            None
        );
        let why = why_not_fired(&home, &elsewhere, &r, &j1, "g", &anns, "Plants")
            .expect("e1 works elsewhere");
        assert!(why.contains("no envoy works in Plants"), "{why}");
        // Read by e1 itself: it is here.
        let by_e1 = [m(1, "e1@x", "E1E1E1"), yuki];
        assert_eq!(
            why_not_fired(&home, &by_e1, &r, &e1, "g", &anns, "Plants"),
            None
        );
    }
}

#[cfg(test)]
mod its_agent {
    use crate::dc::ChatId;
    use crate::hermetic::{address, Install};

    /// `agent`'s copy of the group `person` made as `group`, as `floor`'s
    /// tests find it: the person says something, and it reaches the agent.
    async fn on_agent(i: &Install, person: &str, group: ChatId, agent: &str) -> ChatId {
        i.says(person, group, "hello").await;
        let account = i.agent(agent).0.account;
        i.deliver()
            .await
            .iter()
            .find(|a| a.account == Some(account))
            .expect("the group reached the agent")
            .chat_id
    }

    /// The agent whose account a fired `s` runs on, if any.
    async fn runs_on(i: &Install, s: vilago_core::Schedule) -> Option<String> {
        super::schedule_fire_account(&i.accounts, &i.st.registry, &s)
            .await
            .map(|(inst, _, _)| inst.agent.0)
    }

    /// **A one-shot whose time passed while the harness was down is folded
    /// out at boot, and said in its room** (#1701, j2 on #1785): what
    /// `boot` hands `reap_missed_schedules`, a `Here` on its home. The job is
    /// recorded `Missed` with why, it's no longer live, and the room is told.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_one_shot_missed_while_down_is_folded_out_and_said_in_its_room() {
        let i = Install::new("reap-missed", &[("yuki", &["rm1"])]).await;
        let group = i.group("yuki", "plants", &["rm1"]).await;
        let chat = on_agent(&i, "yuki", group, "rm1").await;
        let (_, rm1) = i.agent("rm1");
        let c = crate::dc::chat(&rm1, chat).await.unwrap();
        let conv = vilago_core::ConvId::from_grpid(&c.grpid).expect("a group's conv");
        let now = vilago_core::now();
        let store = vilago_core::Schedules::open(&i.home).unwrap();
        // Set two hours ago, for an hour ago, while nothing ran.
        let s = store
            .create(
                conv,
                String::new(),
                "water the plants".into(),
                false,
                vilago_core::HumanId("yuki".into()),
                None,
                Some(now - 3600),
                false,
                now - 7200,
            )
            .unwrap();
        assert!(store.live(now).unwrap().iter().any(|l| l.id == s.id));

        super::reap_missed_schedules(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();

        let why = "the harness was down at that time";
        assert!(
            store.all().unwrap().iter().any(|a| matches!(a,
                vilago_core::ScheduleAct::Missed { id, why: w, .. } if *id == s.id && w == why)),
            "folded out with Missed"
        );
        assert!(
            store
                .live(vilago_core::now())
                .unwrap()
                .iter()
                .all(|l| l.id != s.id),
            "no longer live"
        );
        i.deliver().await;
        let said = i.texts("yuki", group).await;
        assert!(
            said.iter().any(
                |t| t.contains(&format!("[scheduled job {} did not run]", s.id.0))
                    && t.contains(why)
            ),
            "{said:?}"
        );
    }

    /// **A job an agent set on a work turn runs on that agent's account and
    /// no other** (#1372). In a group with both of Yuki's agents, a job nobody
    /// set runs on the first that is there, and one ia2 set runs on ia2. In
    /// ia1's one-to-one with Yuki, ia2's job runs on nobody's, rather than as
    /// ia1, which is what happened to j2's merge jobs in Yuki's chat with j9.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_runs_on_the_agent_that_set_it() {
        let i = Install::new("its-agent", &[("yuki", &["ia1", "ia2"])]).await;
        let group = i.group("yuki", "crew", &["ia1", "ia2"]).await;
        let chat = on_agent(&i, "yuki", group, "ia1").await;
        let (_, ia1) = i.agent("ia1");
        let c = crate::dc::chat(&ia1, chat).await.unwrap();
        let crew = vilago_core::ConvId::from_grpid(&c.grpid).expect("a group's conv");
        // ia1's own chat with Yuki, which Yuki has written in.
        let dm = i.one_to_one("yuki", "ia1").await;
        i.says("yuki", dm, "hi").await;
        i.deliver().await;
        let ia1s = vilago_core::ConvId::direct(&address("ia1"), &address("yuki"));
        let ia2 = vilago_core::InstanceKey::new("yuki", "ia2");
        let store = vilago_core::Schedules::open(&i.home).unwrap();
        let yuki = vilago_core::HumanId("yuki".into());
        let job = |conv: &vilago_core::ConvId, agent: Option<&vilago_core::InstanceKey>| {
            let now = vilago_core::now();
            match agent {
                Some(a) => store.create_for_its_agent(
                    conv.clone(),
                    "0 9 * * *".into(),
                    "gate and merge".into(),
                    true,
                    yuki.clone(),
                    None,
                    None,
                    false,
                    a.clone(),
                    now,
                ),
                None => store.create(
                    conv.clone(),
                    "0 9 * * *".into(),
                    "standup".into(),
                    true,
                    yuki.clone(),
                    None,
                    None,
                    false,
                    now,
                ),
            }
            .unwrap()
        };
        assert_eq!(runs_on(&i, job(&crew, None)).await.as_deref(), Some("ia1"));
        assert_eq!(
            runs_on(&i, job(&crew, Some(&ia2))).await.as_deref(),
            Some("ia2")
        );
        assert_eq!(runs_on(&i, job(&ia1s, None)).await.as_deref(), Some("ia1"));
        assert_eq!(
            runs_on(&i, job(&ia1s, Some(&ia2))).await,
            None,
            "ia2's job ran as ia1"
        );
    }
}
