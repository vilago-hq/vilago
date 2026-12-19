//! **What a turn leaves for the harness to carry out, carried out in one
//! place** (#680).
//!
//! A turn's tools cannot reach dc-core, so what a turn asks for -- a file to
//! send, a question to put to a person, a key card or an Agent Config card, a
//! group, an icon change -- is written to a queue, and the harness carries it
//! out after the turn. That list was written out by hand wherever a turn can
//! end, and the copies differed: a work turn's Agent Config card waited for
//! the next 30-second tick, and a scheduled walk's queues waited for some
//! unrelated walk. A queue added later goes here, once, and every place a
//! turn can end gets it.

use anyhow::Result;
use vilago_home::here::Here;

/// **Every queue a turn can leave work in, carried out, in this order**:
/// files, questions, key cards, Claude logins, Agent Config cards, groups,
/// icon changes.
///
/// Each failure is said with `after` -- what just ended -- and the next queue
/// is still carried out. Every queue here is safe to carry out twice: what was
/// done is marked done, so boot and the housekeeping tick call this too, to
/// catch what a failed send or a missed path left.
pub(crate) async fn carry_out_what_turns_asked(at: Here<'_>, after: &str) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    if let Err(e) =
        crate::reviews::deliver_files(vilago_home::here::Here::new(home, accounts, st)).await
    {
        eprintln!("vilago: could not send queued files ({after}): {e:#}");
    }
    // Right after the turn that asked, so a question lands below the agent's
    // own words and directly above where the person types.
    if let Err(e) =
        crate::questions::ask_questions(vilago_home::here::Here::new(home, accounts, st)).await
    {
        eprintln!("vilago: could not ask waiting questions ({after}): {e:#}");
    }
    // What the answers to asks of another person's agent said (#689): rows
    // opened or declined, after the questions so an answer just taken is
    // carried out on the same pass.
    if let Err(e) = crate::asks::carry_out(vilago_home::here::Here::new(home, accounts, st)).await {
        eprintln!("vilago: could not carry out the answers to asks ({after}): {e:#}");
    }
    if let Err(e) =
        crate::keycard::send_key_cards(vilago_home::here::Here::new(home, accounts, st)).await
    {
        eprintln!("vilago: could not send waiting key cards ({after}): {e:#}");
    }
    if let Err(e) =
        crate::claudelogin::start_claude_logins(vilago_home::here::Here::new(home, accounts, st))
            .await
    {
        eprintln!("vilago: could not start waiting Claude logins ({after}): {e:#}");
    }
    if let Err(e) =
        crate::agentcard::send_agent_cards(vilago_home::here::Here::new(home, accounts, st)).await
    {
        eprintln!("vilago: could not send waiting Agent Config cards ({after}): {e:#}");
    }
    if let Err(e) =
        crate::groups::make_groups(vilago_home::here::Here::new(home, accounts, st)).await
    {
        eprintln!("vilago: could not make the groups asked for ({after}): {e:#}");
    }
    if let Err(e) =
        crate::badge::carry_out_icon_requests(vilago_home::here::Here::new(home, accounts, st))
            .await
    {
        eprintln!("vilago: could not change waiting icons ({after}): {e:#}");
    }
    // **Last, the calls a turn asked for** (#935): after everything it said,
    // so the person reads "I'll ring you" and then the phone rings.
    if let Err(e) = crate::calls::place_calls(home, accounts, st).await {
        eprintln!("vilago: could not place the calls asked for ({after}): {e:#}");
    }
}

/// **What an unfinished sign-in request is called** (#990 review), by its
/// kind: a Codex ask is not "the Claude sign-in page".
fn sign_in_called(kind: &str) -> &'static str {
    match kind {
        vilago_core::claudelogins::KIND => "Claude sign-in",
        vilago_core::claudelogins::CODEX => "Codex sign-in",
        // One this run does not know, from a newer one (#990 minors review):
        // still settled.
        _ => "sign-in",
    }
}
/// **At boot: what the last run was sending when it stopped** (#878).
///
/// Each was claimed before its send. One with no outcome may have gone out or
/// not, and that cannot be told, so it is failed and the agent that asked
/// says so where it was asked. A possible "did it arrive?" is better than a
/// possible second copy, which cannot be taken back. Groups and icons made
/// the same choice (`resume_groups`, `fail_unfinished_icon_requests`).
pub(crate) async fn settle_unfinished_sends(at: Here<'_>) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    // What a stopped run's sign-ins and checks left, a login in each (#990
    // review).
    crate::reauth::sweep_renewing(home);
    const WHY: &str = "the harness stopped while it was being sent";
    match vilago_core::Outbox::open(home).and_then(|o| Ok((o.unfinished()?, o))) {
        Ok((files, outbox)) => {
            for f in files {
                if let Err(e) = outbox.failed(f.seq, WHY) {
                    eprintln!("vilago: could not settle {}: {e:#}", f.path);
                    continue;
                }
                let name = crate::reviews::file_name_of(&f.path);
                eprintln!("vilago: {} may not have sent {}: {WHY}", f.by.0, name);
                let said = format!(
                    "[{}] I may not have sent {name}: the harness stopped while it was being sent. \
                     If it didn't arrive, ask me again.",
                    f.by.0
                );
                if let Err(e) =
                    crate::reviews::say_in_room(accounts, st, &f.conv, &f.by, &said).await
                {
                    eprintln!("vilago: and could not say so: {e:#}");
                }
            }
        }
        Err(e) => eprintln!("vilago: could not read the outbox at startup: {e:#}"),
    }
    // The three lines that open the Tasks app. Each store's `unfinished` is
    // the requests claimed and never answered.
    let lines: Vec<(
        vilago_core::HumanId,
        vilago_core::AgentId,
        vilago_core::ConvId,
        &str,
    )> = {
        let mut out = Vec::new();
        let mut settle = |found: Result<
            Vec<(
                u64,
                vilago_core::HumanId,
                vilago_core::AgentId,
                vilago_core::ConvId,
            )>,
        >,
                          refuse: &dyn Fn(u64) -> Result<()>,
                          what: &'static str| match found {
            Ok(rs) => {
                for (seq, human, agent, conv) in rs {
                    match refuse(seq) {
                        Ok(()) => out.push((human, agent, conv, what)),
                        Err(e) => eprintln!("vilago: could not settle a {what} request: {e:#}"),
                    }
                }
            }
            Err(e) => eprintln!("vilago: could not read the {what} requests at startup: {e:#}"),
        };
        match vilago_core::keycards::KeyCards::open(home) {
            Ok(s) => settle(
                s.unfinished().map(|rs| {
                    rs.into_iter()
                        .map(|r| (r.seq, r.human, r.asked_by, r.conv))
                        .collect()
                }),
                &|seq| s.refused(seq, WHY),
                "Setup",
            ),
            Err(e) => eprintln!("vilago: could not open the key card requests: {e:#}"),
        }
        match vilago_core::claudelogins::ClaudeLogins::open(home) {
            Ok(s) => {
                let unfinished = s.unfinished();
                // Every kind there is, not only the two this run knows (#990
                // minors review); a read that failed is said once.
                let mut kinds: Vec<String> = match &unfinished {
                    Ok(rs) => rs.iter().map(|r| r.kind.clone()).collect(),
                    Err(_) => vec![vilago_core::claudelogins::KIND.to_string()],
                };
                kinds.sort();
                kinds.dedup();
                for kind in &kinds {
                    settle(
                        unfinished
                            .as_ref()
                            .map(|rs| {
                                rs.iter()
                                    .filter(|r| &r.kind == kind)
                                    .map(|r| {
                                        (r.seq, r.human.clone(), r.asked_by.clone(), r.conv.clone())
                                    })
                                    .collect()
                            })
                            .map_err(|e| anyhow::anyhow!("{e:#}")),
                        &|seq| s.refused(seq, WHY),
                        sign_in_called(kind),
                    );
                }
            }
            Err(e) => eprintln!("vilago: could not open the Claude login requests: {e:#}"),
        }
        match vilago_core::agentcards::AgentCards::open(home) {
            Ok(s) => settle(
                s.unfinished().map(|rs| {
                    rs.into_iter()
                        .map(|r| (r.seq, r.human, r.asked_by, r.conv))
                        .collect()
                }),
                &|seq| s.refused(seq, WHY),
                "agent page",
            ),
            Err(e) => eprintln!("vilago: could not open the Agent Config card requests: {e:#}"),
        }
        out
    };
    // **A call the last run claimed and never placed** (#935): it may have
    // rung with nobody on our end to hold it. Not rung again -- a second ring
    // for one ask is worse than a missed one -- and what it was for is sent.
    match vilago_core::callrequests::CallRequests::open(home).and_then(|s| Ok((s.unfinished()?, s)))
    {
        Ok((calls, store)) => {
            for r in calls {
                if let Err(e) = store.refused(r.seq, WHY) {
                    eprintln!("vilago: could not settle call #{}: {e:#}", r.seq);
                    continue;
                }
                let key = vilago_core::InstanceKey {
                    human: r.human,
                    agent: r.asked_by,
                };
                eprintln!(
                    "vilago: {key} may have rung {} as the harness stopped",
                    key.human.0
                );
                crate::calls::say_it_instead(
                    accounts,
                    st,
                    &key,
                    &r.conv,
                    &r.asked,
                    crate::calls::Instead::Stopped,
                )
                .await;
            }
        }
        Err(e) => eprintln!("vilago: could not read the call requests at startup: {e:#}"),
    }
    for (human, agent, conv, what) in lines {
        let key = vilago_core::InstanceKey { human, agent };
        eprintln!("vilago: {key} may not have posted the {what} line: {WHY}");
        crate::cards::say_refused(
            accounts,
            st,
            &key,
            &conv,
            format!(
                "[{}] I may not have posted the line that opens the {what} page: the harness \
                 stopped while it was being sent. If it isn't above, ask me again.",
                key.agent.0
            ),
        )
        .await;
    }
}

/// **What follows a walk of a room**, a message's or a scheduled job's: the
/// wakes for work the turns moved, then [`carry_out_what_turns_asked`], then
/// giving up on marks whose copy never arrived.
pub(crate) async fn after_a_walk(at: Here<'_>, after: &str) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    // A turn may have moved work. Delivering here rather than inside the turn
    // keeps it out of the tool: the store is authoritative, and a wake is the
    // harness's job, not the caller's.
    if let Err(e) = crate::work::deliver_wakes(home, accounts, st).await {
        eprintln!("vilago: wake delivery failed ({after}): {e:#}");
    }
    carry_out_what_turns_asked(at, after).await;
    // A queue that only grows is indistinguishable from one that is working,
    // and an agent silently owing a mark forever is the failure this whole
    // mechanism replaced.
    crate::ring::expire_owed(home);
}

#[cfg(test)]
mod what_a_stopped_run_was_sending {
    use super::*;
    use crate::accounts::AccountMap;
    use crate::state::State;

    /// **A send another run has claimed is left to it** (#878): the drains
    /// claim before sending, so a claimed file or line is skipped, not sent a
    /// second time. With no accounts here, a drain that did try would fail
    /// the request on the spot, and that failure is what this looks for.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_send_another_run_claimed_is_left_to_it() {
        let home = vilago_core::test_support::scratch("vilago-claimed-elsewhere");
        let conv = vilago_core::ConvId("room".into());
        let j1 = vilago_core::AgentId("j1".into());
        let outbox = vilago_core::Outbox::open(&home).unwrap();
        let file = outbox.ask(&j1, &conv, "/room/app.xdc", "").unwrap().seq;
        assert!(outbox.claim(file).unwrap(), "claimed by another run");
        let logins = vilago_core::claudelogins::ClaudeLogins::open(&home).unwrap();
        let login = logins
            .request(
                &vilago_core::HumanId("yuki".into()),
                &j1,
                &conv,
                &vilago_core::TurnId::message("m@x"),
            )
            .unwrap();
        assert!(logins.claim(login).unwrap());

        carry_out_what_turns_asked(
            Here::new(&home, &AccountMap::new(), &State::default()),
            "a test",
        )
        .await;

        assert!(
            !outbox.all().unwrap().iter().any(|e| matches!(
                e.kind,
                vilago_core::outbox::Kind::Failed { .. } | vilago_core::outbox::Kind::Sent { .. }
            )),
            "the file was not tried: {:?}",
            outbox.all().unwrap()
        );
        assert_eq!(
            logins.refusal(login).unwrap(),
            None,
            "the line was not tried"
        );
    }

    /// **A file is claimed before it is sent** (#878): the claim is on disk
    /// before the outcome, so a run that dies between them leaves a claim
    /// for boot to settle, not an ask the next pass sends again. With no
    /// accounts the send fails, which is an outcome like any other.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_is_claimed_before_its_outcome_is_written() {
        let home = vilago_core::test_support::scratch("vilago-claimed-first");
        let outbox = vilago_core::Outbox::open(&home).unwrap();
        let file = outbox
            .ask(
                &vilago_core::AgentId("j1".into()),
                &vilago_core::ConvId("room".into()),
                "/room/app.xdc",
                "",
            )
            .unwrap()
            .seq;

        carry_out_what_turns_asked(
            Here::new(&home, &AccountMap::new(), &State::default()),
            "a test",
        )
        .await;

        use vilago_core::outbox::Kind;
        let after: Vec<&'static str> = outbox
            .all()
            .unwrap()
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Asked { .. } if e.seq == file => Some("asked"),
                Kind::Claimed { asked } if *asked == file => Some("claimed"),
                Kind::Sent { asked, .. } | Kind::Failed { asked, .. } if *asked == file => {
                    Some("settled")
                }
                _ => None,
            })
            .collect();
        assert_eq!(after, ["asked", "claimed", "settled"]);
    }

    /// **An unfinished sign-in is called by its kind** (#990 review): a
    /// Codex ask is not "the Claude sign-in page".
    #[test]
    fn an_unfinished_sign_in_is_called_by_its_kind() {
        assert_eq!(
            sign_in_called(vilago_core::claudelogins::KIND),
            "Claude sign-in"
        );
        assert_eq!(
            sign_in_called(vilago_core::claudelogins::CODEX),
            "Codex sign-in"
        );
        // A kind this run does not know (#990 minors review): still settled.
        assert_eq!(sign_in_called("future"), "sign-in");
    }

    /// **Boot fails what a run claimed and never settled** (#878), so the
    /// next pass does not send it again: a file and a Claude sign-in line,
    /// each claimed as a run that died mid-send would have left them.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_claimed_send_with_no_outcome_is_failed_not_sent_again() {
        let home = vilago_core::test_support::scratch("vilago-unfinished-sends");
        let outbox = vilago_core::Outbox::open(&home).unwrap();
        let conv = vilago_core::ConvId("room".into());
        let j1 = vilago_core::AgentId("j1".into());
        let file = outbox.ask(&j1, &conv, "/room/app.xdc", "").unwrap().seq;
        assert!(outbox.claim(file).unwrap());
        let logins = vilago_core::claudelogins::ClaudeLogins::open(&home).unwrap();
        let login = logins
            .request(
                &vilago_core::HumanId("yuki".into()),
                &j1,
                &conv,
                &vilago_core::TurnId::message("m@x"),
            )
            .unwrap();
        assert!(logins.claim(login).unwrap());

        settle_unfinished_sends(Here::new(&home, &AccountMap::new(), &State::default())).await;

        assert!(outbox.unfinished().unwrap().is_empty());
        assert!(outbox.pending().unwrap().is_empty(), "not sent again");
        assert!(outbox.all().unwrap().iter().any(|e| matches!(
            &e.kind,
            vilago_core::outbox::Kind::Failed { asked, .. } if *asked == file
        )));
        assert!(logins.unfinished().unwrap().is_empty());
        assert!(logins.unsent().unwrap().is_empty(), "not posted again");
        assert!(logins.refusal(login).unwrap().is_some());
    }
}
