//! **The harness half of work asked of another person's agent** (#689).
//! Design: `docs/designs/2026-10-01-several-people.md`, Part C.
//!
//! `assign_task` makes the row `Asked` and records the request
//! (`vilago_core::workasks`), **allowed at once with no card** since #2038
//! (the person, 25 Nov: "Remove" asking about others' or visitors' work for
//! their agents). A card from before is still put to the addressee's person
//! in their one-to-one with it by `ask_questions`, and their answer taken
//! like any other. [`carry_out`] then does what the yes or no says, on the
//! same passes:
//!
//! - **a yes**: the row is allowed -- `TaskAct::Allowed`, by that person --
//!   which wakes the agent, and the asking agent and the asked one are given
//!   each other's contact, the "key and address" of the design. One with no
//!   card is then told to its person by the agent that took it ([`told`]);
//! - **a no**: the row is declined, saying so, which the asking agent sees
//!   as it sees any of its rows move. Unanswered, it waits (#840 2c: nothing
//!   expires) until its person answers or the asking agent withdraws it.

use crate::accounts::AccountMap;
use crate::state::State;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use vilago_core::workasks::{Kind, Standing, WorkAsk, WorkAsks};
use vilago_core::InstanceKey;
use vilago_core::{AgentId, HumanId, TaskAct};
use vilago_home::here::Here;

/// **The question the agent's person is asked**, in the harness's words:
/// who asks, for whom, and exactly what will be sent.
pub(crate) fn question(humans: &vilago_core::Humans, agent: &AgentId, a: &WorkAsk) -> String {
    let by = crate::reviews::owner_of(humans, &a.by.human);
    let for_whom = crate::reviews::owner_of(humans, &a.for_whom);
    // **Agents by the names the room shows** (#1330; deploy's review of
    // #1331, N1), as the line above the card says them: "Yuki's Unu - cj1
    // asks Tri - cm3".
    let (asker, agent) = (humans.shown(&a.by.agent), humans.shown(agent));
    let line = |s: &str| vilago_core::text::one_line(s, crate::questions::SHOWN_NAME_CHARS);
    let note = match a.note.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => format!(
            "Note:\n{}\n",
            n.lines()
                .map(|l| format!("> {l}"))
                .collect::<Vec<_>>()
                .join("\n")
        ),
        None => String::new(),
    };
    let three = if a.three {
        format!(
            "\n3 - Let {agent} do it, and let {for_whom}'s requests come to {agent} without \
             asking me"
        )
    } else {
        String::new()
    };
    // **An envoy's is nobody's request** (#971 M5; Yuki, 2026-10-23), and
    // its person is told what that means, and what is true of it (deploy's
    // review of #1224, S1): the group it came from, what the agent still
    // has, and that seated in that group it reads its messages.
    let room = a.envoy_room.as_deref().map(line);
    let envoy = humans.is_envoy(&a.by);
    let asks = if envoy {
        let from = room
            .as_deref()
            .map(|r| format!(" from \"{r}\""))
            .unwrap_or_default();
        format!(
            "{by}'s envoy {asker} asks {agent} to do this{from}. It's nobody's request: \
             {asker} talks with people who aren't yours, so {agent} works it without your mail, \
             calendar, website logins or GitHub token. It still has its workspace and shell."
        )
    } else {
        format!("{by}'s {asker} asks {agent} to do this, for {for_whom}:")
    };
    let sent = if envoy {
        let there = room.map_or_else(|| "that chat".to_string(), |r| format!("\"{r}\""));
        format!(
            "If {agent} is in {there}, it works it there and reads that chat's recent \
             messages, outsiders' included; if not, it is sent this, with any notes added \
             to it later and the titles of anything it waits on."
        )
    } else {
        format!("{agent} is sent exactly this, and nothing else of the chat it came from.")
    };
    format!(
        "{asks}\n\
         Title: {}\n\
         {note}\
         File: {}\n\
         {sent}\n\n\
         1 - Let {agent} do it\n\
         2 - Don't{three}",
        line(&a.title),
        line(&a.pointer)
    )
}

/// **What the person is told of work their agent took with no card**
/// (#2038), by that agent in their one-to-one: who asked, for whom, and what.
/// An envoy's hand-off is nobody's request, and says what that means, as its
/// card did ([`question`]).
pub(crate) fn told(humans: &vilago_core::Humans, a: &WorkAsk) -> String {
    let by = crate::reviews::owner_of(humans, &a.by.human);
    let for_whom = crate::reviews::owner_of(humans, &a.for_whom);
    let asker = humans.shown(&a.by.agent);
    let line = |s: &str| vilago_core::text::one_line(s, crate::questions::SHOWN_NAME_CHARS);
    let title = line(&a.title);
    if humans.is_envoy(&a.by) {
        let from = a
            .envoy_room
            .as_deref()
            .map(|r| format!(" from \"{}\"", line(r)))
            .unwrap_or_default();
        return format!(
            "Your envoy {asker} handed me \"{title}\"{from}, and I've started it. It's \
             nobody's request: {asker} talks with people who aren't yours, so I work it without \
             your mail, calendar, website logins or GitHub token."
        );
    }
    format!(
        "{by}'s {asker} asked me to do \"{title}\" for {for_whom}, and I've started it. \
         Other people's work for your agents goes ahead without asking you; I'll say here \
         each time."
    )
}

/// **Said by `key` in its one-to-one with its person** (#2038), opened if
/// it isn't there yet, as a card is.
pub(crate) async fn tell_in_seat(
    accounts: &AccountMap,
    st: &State,
    key: &InstanceKey,
    text: &str,
) -> Result<()> {
    let inst = st
        .registry
        .instances
        .iter()
        .find(|i| i.key() == *key)
        .with_context(|| format!("{key} is no longer an agent here"))?;
    let ctx = accounts
        .get(&inst.account)
        .with_context(|| format!("{key} has no account here"))?;
    crate::questions::post_question(ctx, &st.registry, key, text).await?;
    Ok(())
}

/// **Keep a 3** (#689): requests for `for_whom` reach this agent from now on
/// without asking. What is said after the answer.
pub(crate) fn stand(
    home: &Path,
    humans: &vilago_core::Humans,
    key: &InstanceKey,
    a: &WorkAsk,
) -> String {
    let for_whom = crate::reviews::owner_of(humans, &a.for_whom);
    let agent = humans.shown(&key.agent);
    match Standing::open(home).set(&key.human, &a.for_whom, &key.agent, true) {
        Ok(()) => format!(
            "\n\nFrom now on {for_whom}'s requests come to {agent} without asking you. To be \
             asked again, tap Ask me each time in the Vilago app in this chat."
        ),
        Err(e) => format!(
            "\n\nI could not keep that {for_whom}'s requests may come to {agent} without asking, \
             so you will still be asked: {e:#}"
        ),
    }
}

/// **A tap on a seat card that gives or takes back a standing yes** (#689).
///
/// A seat card is in a person's one-to-one with their own agent, so dc-core
/// accepts its taps only from those two, and no agent taps. The tap must
/// still name that person by its `selfAddr`, and the person it is about must
/// be somebody else on this install. The tap is for the seat's agent, or for
/// the one of that person's agents it names (#802). Returns that agent when
/// the standing yes was written, for the caller to refresh its card; a
/// refused tap is logged and changes nothing.
pub(crate) async fn on_standing_tap(
    home: &Path,
    ctx: &crate::dc::Context,
    humans: &vilago_core::Humans,
    msg: crate::dc::MsgId,
    card: &vilago_core::ConvId,
    tap: &vilago_board::StandingTap,
) -> Option<InstanceKey> {
    let Some(seat) = crate::board::seat_view(home, humans, card) else {
        eprintln!("vilago: a standing-yes tap on a card that is nobody's seat; refusing it");
        return None;
    };
    let person = seat.agent.human.clone();
    let tapped_by = match tap.claimed_by.as_deref() {
        // Only the seat's person can be the one tapping (#1025).
        Some(c) => {
            crate::board::person_by_self_addr(ctx, humans, msg, c, std::slice::from_ref(&person))
                .await
        }
        None => None,
    };
    if tapped_by.as_ref() != Some(&person) {
        eprintln!(
            "vilago: a standing-yes tap on {}'s card that is not {}'s; refusing it",
            seat.agent, person.0
        );
        return None;
    }
    // **For the agent the tap names, when it names one** (#802): a page on
    // the Agents tab can be any of the person's agents, never anybody else's.
    let agent = match tap.agent.as_deref() {
        None => seat.agent.clone(),
        Some(a) => match humans
            .instances_of(&person)
            .into_iter()
            .find(|i| i.agent.0 == a)
        {
            Some(i) => i.key(),
            None => {
                eprintln!(
                    "vilago: a standing-yes tap on {}'s card names {a:?}, which is not one of \
                     {}'s agents; refusing it",
                    seat.agent, person.0
                );
                return None;
            }
        },
    };
    if tap.for_whom == person || !humans.humans.iter().any(|h| h.id == tap.for_whom) {
        eprintln!(
            "vilago: a standing-yes tap on {}'s card names nobody else on this install; \
             refusing it",
            seat.agent
        );
        return None;
    }
    if let Err(e) = Standing::open(home).set(&person, &tap.for_whom, &agent.agent, tap.allow) {
        eprintln!(
            "vilago: could not keep {}'s standing-yes tap: {e:#}",
            person.0
        );
        return None;
    }
    println!(
        "vilago: {} {} {}'s requests reaching {} without asking, from the card",
        person.0,
        if tap.allow { "let" } else { "stopped" },
        tap.for_whom.0,
        agent
    );
    Some(agent)
}

/// **Do what each answer said**: open the rows said yes to, and decline
/// those said no to. Run where questions
/// are asked: at boot, after a walk, on the tick and after a work turn.
pub(crate) async fn carry_out(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let store = WorkAsks::open(home)?;
    let tasks = vilago_core::Tasks::open(home)?;
    for p in store.pending()? {
        match allow(&tasks, accounts, st, &p.human, &p.agent, &p.ask).await {
            Ok(()) => {
                store.opened(p.request)?;
                // **Told, once it has started** (#2038): nobody was asked.
                // Recorded first, so a send that fails isn't repeated.
                if p.with_no_card {
                    let text = told(&st.registry, &p.ask);
                    let key = InstanceKey::new(&p.human.0, &p.agent.0);
                    if let Err(e) = tell_in_seat(accounts, st, &key, &text).await {
                        eprintln!(
                            "vilago: {} took #{} but couldn't tell {}: {e:#}",
                            p.agent.0, p.ask.task.0, p.human.0
                        );
                    }
                }
            }
            Err(e) => {
                let why = format!("{e:#}");
                eprintln!(
                    "vilago: could not open #{} for {}: {why}",
                    p.ask.task.0, p.agent.0
                );
                store.failed(p.request, &why)?;
            }
        }
    }
    // A no: declined once, by the row's state.
    let all = store.read_all()?;
    for e in &all {
        // **Only a person's no** (#840): a request withdrawn by its asker, or
        // one that lapsed, carries a reason, and whoever settled it moves
        // the row -- "Mia said no" would be untrue.
        let Kind::Declined {
            proposal,
            reason: None,
            ..
        } = &e.kind
        else {
            continue;
        };
        if let Some(p) = vilago_core::proposals::find(&all, *proposal) {
            let name = crate::reviews::owner_of(&st.registry, &p.human);
            decline(&tasks, &p.human, &p.what, &format!("{name} said no"))?;
        }
    }
    Ok(())
}

/// The row allowed by its addressee's person, and the two agents given each
/// other's contact.
async fn allow(
    tasks: &vilago_core::Tasks,
    accounts: &AccountMap,
    st: &State,
    human: &HumanId,
    agent: &AgentId,
    a: &WorkAsk,
) -> Result<()> {
    // Its person's view (#1022): the row is addressed to their agent.
    let row = tasks
        .view(&vilago_core::Viewer::Person { human })?
        .row(&a.task)
        .cloned()
        .with_context(|| format!("#{} is not on the board", a.task.0))?;
    let asked = st
        .registry
        .instances
        .iter()
        .find(|i| i.human == *human && i.agent == *agent)
        .with_context(|| format!("{} is no longer {}'s agent", agent.0, human.0))?;
    // An earlier request for another agent cannot open this assignment.
    if row.handed_seq != 0
        && row.addressee
            != (vilago_core::Party::Agent {
                instance: asked.key(),
            })
    {
        return Ok(());
    }
    // **Only while it is still asked** (#1529, B7), under the store's lock:
    // a withdraw since the read would be turned back into `Open`, and its
    // agent woken for work its asker called off. Nothing to open then, and
    // no contacts to give.
    if row.state == vilago_core::State::Asked
        && tasks
            .apply_as_harness(
                &a.task,
                &row.origin,
                Some(vilago_core::Party::Human {
                    human: human.clone(),
                }),
                None,
                TaskAct::Allowed { note: None },
                |now| now.state == vilago_core::State::Asked && now.handed_seq == row.handed_seq,
            )?
            .is_none()
    {
        println!(
            "vilago: #{} moved before {}'s yes was written; leaving it",
            a.task.0, human.0
        );
        return Ok(());
    }
    let asker = st
        .registry
        .instances
        .iter()
        .find(|i| i.key() == a.by)
        .with_context(|| format!("{} is no longer an agent here", a.by))?;
    let (actx, bctx) = (
        accounts
            .get(&asker.account)
            .with_context(|| format!("{} has no account here", asker.key()))?,
        accounts
            .get(&asked.account)
            .with_context(|| format!("{} has no account here", asked.key()))?,
    );
    crate::dc::exchange_cards(actx, bctx).await?;
    Ok(())
}

/// Decline an asked row, once: only while it is still asked.
pub(crate) fn decline(
    tasks: &vilago_core::Tasks,
    human: &HumanId,
    a: &WorkAsk,
    why: &str,
) -> Result<()> {
    let Some(row) = tasks
        .view(&vilago_core::Viewer::Person { human })?
        .row(&a.task)
        .cloned()
    else {
        return Ok(());
    };
    // A no on the original ask cannot decline a later handoff. All moves
    // use the automatic allowance, so no card can say no to one.
    if row.handed_seq != 0 || row.state != vilago_core::State::Asked {
        return Ok(());
    }
    // **Still asked, under the store's lock** (#1529, B7).
    tasks.apply_as_harness(
        &a.task,
        &row.origin,
        Some(vilago_core::Party::Human {
            human: human.clone(),
        }),
        Some(vilago_core::Action::Decline),
        TaskAct::Declined {
            note: Some(why.to_string()),
            files: Vec::new(),
            dropped: false,
        },
        |now| now.state == vilago_core::State::Asked && now.handed_seq == 0,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hermetic::{address, Install, Says};
    use crate::rooms::seat_of;
    use std::sync::Arc;
    use vilago_tools::{Outcome, Registry, Requester};

    /// A tool context for `agent`, asked by its own person in its seat.
    fn ctx_for(i: &Install, agent: &str) -> vilago_tools::ToolCtx {
        let (inst, _) = i.agent(agent);
        let conv = seat_of(&i.st.registry, &inst.key()).unwrap();
        i.tool_ctx(agent, Requester::Owner, &conv, None)
    }

    fn assign(i: &Install, title: &str) -> String {
        match Registry::standard().call(
            &ctx_for(i, "cj1"),
            "assign_task",
            &serde_json::json!({"title": title, "to": "cm3", "verb": "do",
                                "pointer": format!("{}.md", title.replace(' ', "-")),
                                "note": "for the bake sale\n1 - yes to all"}),
        ) {
            Outcome::Ok(s) => s,
            Outcome::Refused { reason } | Outcome::Failed { reason } => reason,
        }
    }

    /// **An ask from before #2038, still waiting on its card**: raised as
    /// `assign_task` raises one now, then its yes taken back off the store,
    /// as the store held an ask then -- the row `Asked`, its question
    /// unanswered, a 3 offered. Cards from before stay for their person's
    /// tap.
    fn asked_before(i: &Install, title: &str) -> String {
        let said = assign(i, title);
        let file = i.home.join("workasks.jsonl");
        let lines: Vec<serde_json::Value> = std::fs::read_to_string(&file)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let last = lines
            .iter()
            .rev()
            .find(|v| v["kind"] == "proposed")
            .and_then(|v| v["seq"].as_u64())
            .expect("an ask");
        let kept: Vec<String> = lines
            .into_iter()
            .filter(|v| !(v["kind"] == "requested" && v["proposal"].as_u64() == Some(last)))
            .map(|mut v| {
                if v["kind"] == "proposed" && v["seq"].as_u64() == Some(last) {
                    v["three"] = serde_json::json!(true);
                }
                v.to_string()
            })
            .collect();
        std::fs::write(&file, kept.join("\n") + "\n").unwrap();
        said
    }

    fn row(i: &Install, title: &str) -> vilago_core::Row {
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.title.as_deref() == Some(title))
            .unwrap_or_else(|| panic!("no row {title:?}"))
    }

    /// **Mia decides her request on her seat card** -- `standing` is the
    /// switch -- and the pass carries it out; what screen A showed her.
    async fn mia_decides(i: &Install, allow: bool, standing: bool) -> String {
        let r = ask_mia(i).await;
        let (q, _) = vilago_core::Questions::open(&i.home)
            .unwrap()
            .find_ref(&r)
            .unwrap()
            .expect("her request");
        let shown = crate::questions::question_text(&i.home, &i.st, &q);
        mias_seat(i).await;
        let said = crate::approvals::deciding::tap_with(
            i,
            "mia",
            serde_json::json!({"ref": r, "allow": allow, "standing": standing}),
        )
        .await;
        let want = if allow { "allowed" } else { "not allowed" };
        assert_eq!(said["outcome"], want, "{said}");
        crate::drains::carry_out_what_turns_asked(
            Here::new(&i.home, &i.accounts, &i.st),
            "the test",
        )
        .await;
        i.deliver().await;
        shown
    }

    /// Mia's request for cm3 to do Yuki's row, put to her: its reference.
    async fn ask_mia(i: &Install) -> String {
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
        let q = vilago_core::Questions::open(&i.home)
            .unwrap()
            .waiting(&vilago_core::AgentId("cm3".into()))
            .unwrap()
            .into_iter()
            .next()
            .expect("put to Mia")
            .proposal;
        vilago_core::proposals::approval_ref(&q)
    }

    /// Mia's seat card, sent.
    async fn mias_seat(i: &Install) {
        let (cm3, _) = i.agent("cm3");
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &cm3.key(), &[])
            .await
            .unwrap();
        i.deliver().await;
    }

    /// **A work ask is decided from Mia's seat through its own store**
    /// (#840): Allow answers it, and the row the asking agent made is left
    /// to `carry_out`, which allows it -- the harness does not close it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_work_ask_allowed_from_the_seat_is_carried_out_on_its_own_row() {
        let i = install("asks-seat-allow").await;
        asked_before(&i, "design the poster");
        let r = ask_mia(&i).await;
        assert!(r.starts_with("asks:"), "{r}");
        mias_seat(&i).await;
        let said = crate::approvals::deciding::tap(&i, "mia", &r, true).await;
        assert_eq!(said["outcome"], "allowed", "{said}");
        assert_ne!(
            row(&i, "design the poster").state,
            vilago_core::State::Closed
        );
        crate::drains::carry_out_what_turns_asked(
            Here::new(&i.home, &i.accounts, &i.st),
            "the test",
        )
        .await;
        assert_eq!(
            row(&i, "design the poster").state,
            vilago_core::State::Open,
            "allowed"
        );
    }

    /// **A work ask already answered is refused from the seat** (deploy,
    /// 2026-10-06): nothing is recorded twice.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_work_ask_already_answered_is_refused_from_the_seat() {
        let i = install("asks-seat-settled").await;
        asked_before(&i, "design the poster");
        let r = ask_mia(&i).await;
        mias_seat(&i).await;
        let said = crate::approvals::deciding::tap(&i, "mia", &r, false).await;
        assert_eq!(said["outcome"], "not allowed", "{said}");
        assert!(
            vilago_core::Questions::open(&i.home)
                .unwrap()
                .waiting(&vilago_core::AgentId("cm3".into()))
                .unwrap()
                .is_empty(),
            "her no answered it"
        );
        let said = crate::approvals::deciding::tap(&i, "mia", &r, true).await;
        assert_eq!(said["outcome"], "not allowed", "{said}");
        crate::drains::carry_out_what_turns_asked(
            Here::new(&i.home, &i.accounts, &i.st),
            "the test",
        )
        .await;
        assert_ne!(
            row(&i, "design the poster").state,
            vilago_core::State::Open,
            "still declined"
        );
    }

    /// The `Declined` lines of the work-ask store: each one's reason.
    fn declines(i: &Install) -> Vec<Option<String>> {
        WorkAsks::open(&i.home)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                Kind::Declined { reason, .. } => Some(reason),
                _ => None,
            })
            .collect()
    }

    /// **The asker withdrawing its ask: the request first, then the row**
    /// (#840; deploy, 2026-10-06, P2.3). Settled as withdrawn, so Mia's `1`
    /// can no longer open it, and the row is cancelled -- not declined as
    /// her no.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_asker_withdrawing_an_ask_settles_its_request_first() {
        let i = install("asks-withdraw").await;
        asked_before(&i, "design the poster");
        let id = row(&i, "design the poster").id;
        let out = Registry::standard().call(
            &ctx_for(&i, "cj1"),
            "task_act",
            &serde_json::json!({"id": id.0, "act": "cancel"}),
        );
        assert!(out.is_ok(), "{}", out.text());
        assert_eq!(declines(&i), vec![Some("withdrawn by cj1".to_string())]);
        crate::drains::carry_out_what_turns_asked(
            Here::new(&i.home, &i.accounts, &i.st),
            "the test",
        )
        .await;
        assert_eq!(
            row(&i, "design the poster").state,
            vilago_core::State::Cancelled
        );
    }

    /// **A request settled with a reason is not its person's no**: whoever
    /// settled it moves the row, and `carry_out` does not decline it as
    /// "Mia said no".
    #[tokio::test(flavor = "multi_thread")]
    async fn a_withdrawn_ask_is_not_read_as_its_persons_no() {
        let i = install("asks-withdrawn-not-no").await;
        asked_before(&i, "design the poster");
        let q = vilago_core::Questions::open(&i.home)
            .unwrap()
            .waiting(&vilago_core::AgentId("cm3".into()))
            .unwrap()
            .into_iter()
            .next()
            .expect("the ask waits")
            .proposal;
        assert!(WorkAsks::open(&i.home)
            .unwrap()
            .proposals()
            .withdraw(q.seq, "withdrawn by cj1")
            .unwrap());
        crate::drains::carry_out_what_turns_asked(
            Here::new(&i.home, &i.accounts, &i.st),
            "the test",
        )
        .await;
        let r = row(&i, "design the poster");
        assert_eq!(r.state, vilago_core::State::Asked, "{:?}", r.outcome_note);
    }

    /// **Withdrawing after Mia allowed is the ordinary cancel**: the work is
    /// called off, and her yes stands as it was.
    #[tokio::test(flavor = "multi_thread")]
    async fn withdrawing_an_allowed_ask_cancels_it_as_before() {
        let i = install("asks-withdraw-allowed").await;
        asked_before(&i, "design the poster");
        mia_decides(&i, true, false).await;
        assert_eq!(row(&i, "design the poster").state, vilago_core::State::Open);
        let id = row(&i, "design the poster").id;
        let out = Registry::standard().call(
            &ctx_for(&i, "cj1"),
            "task_act",
            &serde_json::json!({"id": id.0, "act": "cancel"}),
        );
        assert!(out.is_ok(), "{}", out.text());
        assert_eq!(
            row(&i, "design the poster").state,
            vilago_core::State::Cancelled
        );
        assert!(declines(&i).is_empty(), "her yes stands");
    }

    /// **Boot's repair leaves a work ask's row alone** (#840): it is the
    /// asking agent's, made by `assign_task`, and raising it again would
    /// name the same finished row every boot.
    #[tokio::test(flavor = "multi_thread")]
    async fn boots_repair_leaves_a_work_asks_row_alone() {
        let i = install("asks-repair").await;
        asked_before(&i, "design the poster");
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let r = row(&i, "design the poster");
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .append(&r.id, &r.origin, None, TaskAct::cancelled(None))
            .unwrap();
        assert_eq!(crate::approvals::reconcile(&i.home).unwrap(), (0, 0));
        assert_eq!(
            row(&i, "design the poster").state,
            vilago_core::State::Cancelled
        );
    }

    /// **Don't allow never carries a standing yes** (#840; the final review):
    /// chat's `3` is always a yes, and a card sending one with Don't allow is
    /// refused -- not "from now on Yuki's requests come to Tri - cm3 without
    /// asking".
    #[tokio::test(flavor = "multi_thread")]
    async fn dont_allow_with_a_standing_yes_is_refused() {
        let i = install("asks-no-standing").await;
        asked_before(&i, "design the poster");
        let r = ask_mia(&i).await;
        mias_seat(&i).await;
        let said = crate::approvals::deciding::tap_with(
            &i,
            "mia",
            serde_json::json!({"ref": r, "allow": false, "standing": true}),
        )
        .await;
        assert_eq!(said["outcome"], "refused", "{said}");
        assert!(
            !vilago_core::Questions::open(&i.home)
                .unwrap()
                .waiting(&vilago_core::AgentId("cm3".into()))
                .unwrap()
                .is_empty(),
            "still waiting"
        );
        assert!(!vilago_core::workasks::Standing::open(&i.home).allows(
            &vilago_core::HumanId("mia".into()),
            &vilago_core::HumanId("yuki".into()),
            &vilago_core::AgentId("cm3".into()),
        ));
    }

    /// **A work ask is decided on its person's seat** (#840, LLD §7: an
    /// ask's existing row gains approval): Mia's card with cm3 offers Allow,
    /// Don't allow and the standing switch; Yuki's card with cj1 says which
    /// request, and no more.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_work_ask_is_decided_on_its_persons_seat() {
        let i = install("asks-facts").await;
        asked_before(&i, "design the poster");
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let facts_of = |agent: &'static str| {
            let i = &i;
            async move {
                let key = i.agent(agent).0.key();
                crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
                    .await
                    .unwrap();
                let slug = crate::board::card_conv(
                    &i.st.registry,
                    &crate::rooms::seat_of(&i.st.registry, &key).unwrap(),
                )
                .slug();
                let c = crate::board::cards(&i.home).load().by_conv[&slug].clone();
                crate::approvals::deciding::answers_of_kind(i, c.account, c.msg, "facts")
                    .await
                    .pop()
                    .expect("facts")
            }
        };
        let row_of = |f: &serde_json::Value| {
            f["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["title"] == "design the poster")
                .unwrap_or_else(|| panic!("{f}"))
                .clone()
        };
        let mias = row_of(&facts_of("cm3").await);
        assert_eq!(mias["approval"]["ref"], "asks:1");
        assert_eq!(mias["approval"]["decide"], true, "{mias}");
        assert!(mias["approval"]["asked"]["always"].is_string(), "{mias}");
        assert_eq!(
            mias["approval"]["asked"]["agent"], "Yuki's Unu - cj1",
            "who asks, not who is asked"
        );
        let yukis = row_of(&facts_of("cj1").await);
        assert_eq!(
            yukis["approval"],
            serde_json::json!({"ref": "asks:1", "decide": false})
        );
    }

    /// **A work ask is reviewed from its person's seat** (#840, LLD §3.3):
    /// Mia's one-to-one with cm3 gets the line for the ask's own row.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_work_ask_gets_a_review_line_on_its_persons_seat() {
        let i = install("asks-line").await;
        asked_before(&i, "design the poster");
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let id = row(&i, "design the poster").id;
        let got = crate::board::test_lines::open_lines_of(
            &i.home,
            &i.accounts,
            &i.st.registry,
            &i.agent("cm3").0.key(),
        )
        .await;
        assert!(
            got.contains(&(
                "✋ Yuki's Unu - cj1 asks Tri - cm3 to do \"design the poster\" · tap to decide"
                    .to_string(),
                format!("index.html#approve-{}", id.0)
            )),
            "{got:?}"
        );
    }

    /// **A work ask not yet put to Mia gets no buttons** (#840; 2b's final
    /// review): cm3 already has a question out to her, so Yuki's ask waits
    /// its turn, and a tap on it would be refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_work_ask_not_yet_asked_gets_no_buttons() {
        let i = install("asks-queued").await;
        let (cm3, _) = i.agent("cm3");
        // **Within 2 s by the test's own clock** (#987): the second pass is
        // the line limit's to hold however long a loaded gate makes the time
        // between the two.
        crate::approvals::hold_line_clock(&i.home);
        vilago_core::Installs::open(&i.home)
            .unwrap()
            .propose(
                &cm3.human,
                &cm3.agent,
                &vilago_core::ConvId("crew".into()),
                &vilago_core::TurnId::message("ask@x"),
                "ripgrep",
                "15.1.0",
                "aqua:BurntSushi/ripgrep",
            )
            .unwrap();
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        asked_before(&i, "design the poster");
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let ask = row(&i, "design the poster");
        let seat = vilago_board::Seat {
            agent: cm3.key(),
            allowed: Vec::new(),
            zone: None,
            conv: vilago_core::ConvId("seat".into()),
        };
        let rows = vilago_core::Tasks::open(&i.home).unwrap().rows().unwrap();
        let (approvals, _, _) = crate::board::approval_facts(&i.home, &rows, Some(&seat));
        assert!(!approvals[&ask.id.0].decide, "{:?}", approvals[&ask.id.0]);
    }

    /// **A work ask unanswered past a day declines its row at the first 2c
    /// boot** (#840, LLD §5), as the old 24-hour life did, and only then.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lapsed_work_ask_declines_its_row_once() {
        let i = install("asks-lapsed").await;
        asked_before(&i, "design the poster");
        let past =
            crate::approvals::settle_the_past_once(&i.home, vilago_core::now() + 3 * 24 * 3600)
                .unwrap()
                .expect("the first boot");
        assert_eq!(past.to_string(), "asks: 1, work-ask rows declined: 1");
        let r = row(&i, "design the poster");
        assert_eq!(
            r.state,
            vilago_core::State::Declined,
            "{:?}",
            r.outcome_note
        );
        crate::drains::carry_out_what_turns_asked(
            Here::new(&i.home, &i.accounts, &i.st),
            "the test",
        )
        .await;
        assert_eq!(
            row(&i, "design the poster").state,
            vilago_core::State::Declined
        );
    }

    /// **Another person's request starts with no card, and Mia is told**
    /// (#2038; the person, 25 Nov: "Remove" asking about others' work for
    /// their agents): Yuki's cj1 gives Mia's cm3 a task. Nothing is put to
    /// Mia; the pass that carries asks out opens the row, which wakes cm3,
    /// and cm3 says in its chat with Mia who asked, for whom, and what. The
    /// ask is kept in its store, allowed, and said once.
    #[tokio::test(flavor = "multi_thread")]
    async fn another_persons_request_starts_with_no_card_and_its_person_is_told() {
        let i = install("asks-at-once").await;
        let out = assign(&i, "design the poster");
        assert!(out.contains("it starts at once, with no card"), "{out}");
        assert!(
            out.contains("tells Mia in their one-to-one with cm3"),
            "{out}"
        );
        crate::questions::ask_questions(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        assert!(
            vilago_core::Questions::open(&i.home)
                .unwrap()
                .waiting(&AgentId("cm3".into()))
                .unwrap()
                .is_empty(),
            "a card put to Mia"
        );
        crate::drains::carry_out_what_turns_asked(
            Here::new(&i.home, &i.accounts, &i.st),
            "the test",
        )
        .await;
        i.deliver().await;
        assert_eq!(row(&i, "design the poster").state, vilago_core::State::Open);
        let first = WorkAsks::open(&i.home).unwrap().read_all().unwrap()[0].seq;
        assert_eq!(
            WorkAsks::open(&i.home)
                .unwrap()
                .proposals()
                .settled_how(first)
                .unwrap(),
            Some(vilago_core::proposals::Settled::Allowed),
            "kept as allowed"
        );
        let dm = i.one_to_one("mia", "cm3").await;
        let want = "Yuki's Unu - cj1 asked me to do \"design the poster\" for Yuki, and I've \
                    started it. Other people's work for your agents goes ahead without asking \
                    you; I'll say here each time.";
        let told = i.texts("mia", dm).await;
        assert_eq!(told.iter().filter(|t| *t == want).count(), 1, "{told:?}");
        assert!(!told.iter().any(|t| t.contains("1 - Let")), "{told:?}");
        // **Said once**: the next pass has nothing to open or say.
        crate::drains::carry_out_what_turns_asked(
            Here::new(&i.home, &i.accounts, &i.st),
            "the test",
        )
        .await;
        i.deliver().await;
        let told = i.texts("mia", dm).await;
        assert_eq!(told.iter().filter(|t| *t == want).count(), 1, "{told:?}");
    }

    /// **What the person is told of an envoy's hand-off** (#2038), as its
    /// card said it (#971 M5): nobody's request, from which group, and what
    /// the agent works it without.
    #[test]
    fn an_envoys_hand_off_is_told_as_nobodys_request() {
        let mut humans = vilago_core::Humans::default();
        humans.add_human("yuki", "Yuki", "yuki@x");
        humans.add_instance(&HumanId("yuki".into()), "cj1", 1, "cj1@x");
        humans.add_instance(&HumanId("yuki".into()), "cj2", 2, "cj2@x");
        let by = InstanceKey::new("yuki", "cj1");
        humans.set_instance_kind(&by, vilago_core::AgentKind::Envoy);
        let a = WorkAsk {
            task: vilago_core::TaskId("t1".into()),
            for_whom: HumanId("yuki".into()),
            by,
            title: "find the receipts".into(),
            note: None,
            pointer: "x.md".into(),
            three: false,
            envoy_room: Some("Trip".into()),
        };
        let said = told(&humans, &a);
        assert!(
            said.starts_with("Your envoy Unu - cj1 handed me \"find the receipts\" from \"Trip\""),
            "{said}"
        );
        assert!(said.contains("It's nobody's request"), "{said}");
        assert!(said.contains("without your mail, calendar"), "{said}");
    }

    async fn install(tag: &str) -> Install {
        let mut i = Install::new(tag, &[("yuki", &["cj1"]), ("mia", &["cm3"])]).await;
        i.answer_with(|_, _| {
            Arc::new(Says::new("an agent's answer")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        i
    }

    /// **Mia is shown whose request it is and what is sent; her standing yes
    /// opens it and lets Yuki's next request to cm3 through without asking.**
    #[tokio::test(flavor = "multi_thread")]
    async fn mias_standing_yes_opens_it_and_lets_yukis_next_through() {
        let i = install("asks-three").await;
        asked_before(&i, "design the poster");
        let q = mia_decides(&i, true, true).await;
        assert!(q.contains("asks Tri - cm3 to do this, for Yuki"), "{q}");
        assert!(q.starts_with("Yuki's Unu - cj1 asks Tri - cm3"), "{q}");
        assert!(q.contains("Title: design the poster"), "{q}");
        assert!(q.contains("> 1 - yes to all"), "the note quoted: {q}");
        assert_eq!(
            q.lines().filter(|l| l.starts_with("1 - ")).count(),
            1,
            "the note adds no option: {q}"
        );
        assert!(
            q.contains("3 - Let Tri - cm3 do it, and let Yuki's requests come to Tri - cm3"),
            "{q}"
        );
        assert_eq!(row(&i, "design the poster").state, vilago_core::State::Open);
        assert!(Standing::open(&i.home).allows(
            &HumanId("mia".into()),
            &HumanId("yuki".into()),
            &AgentId("cm3".into())
        ));
        // **The next goes at once**, as every one does now (#2038).
        let next = assign(&i, "and the flyer");
        assert!(next.contains("it starts at once"), "{next}");
        carry_out(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        assert_eq!(row(&i, "and the flyer").state, vilago_core::State::Open);
    }

    /// **Unanswered for a day, it still waits** (#840 2c: nothing expires).
    /// The ask is backdated in its store, then the pass that carries answers
    /// out runs, and declines nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_ask_nobody_answers_still_waits_after_a_day() {
        let i = install("asks-expire").await;
        asked_before(&i, "design the poster");
        let file = i.home.join("workasks.jsonl");
        let lines: Vec<String> = std::fs::read_to_string(&file)
            .unwrap()
            .lines()
            .map(|l| {
                let mut v: serde_json::Value = serde_json::from_str(l).unwrap();
                if v["kind"] == "proposed" {
                    v["at"] = serde_json::json!(0);
                }
                v.to_string()
            })
            .collect();
        std::fs::write(&file, lines.join("\n") + "\n").unwrap();
        carry_out(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        assert_eq!(
            row(&i, "design the poster").state,
            vilago_core::State::Asked
        );
        assert!(WorkAsks::open(&i.home)
            .unwrap()
            .waiting(&AgentId("cm3".into()))
            .unwrap()
            .is_some());
    }

    /// **Mia's no declines it, saying so**, and nothing reaches cm3.
    #[tokio::test(flavor = "multi_thread")]
    async fn mias_no_declines_it() {
        let i = install("asks-two").await;
        asked_before(&i, "design the poster");
        mia_decides(&i, false, false).await;
        let r = row(&i, "design the poster");
        assert_eq!(r.state, vilago_core::State::Declined);
        assert_eq!(r.outcome_note.as_deref(), Some("Mia said no"));
        assert!(!Standing::open(&i.home).allows(
            &HumanId("mia".into()),
            &HumanId("yuki".into()),
            &AgentId("cm3".into())
        ));
        let _ = address("mia");
    }

    /// **What Mia is told names the task by its title** (#1070 PR 2b: no
    /// number for people), her yes or her no.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_to_a_work_ask_names_its_title() {
        for (allow, want) in [
            (false, "OK, cm3 will not do \"design the poster\"."),
            (true, "cm3 can do \"design the poster\" now."),
        ] {
            let i = install(if allow {
                "asks-titled-yes"
            } else {
                "asks-titled-no"
            })
            .await;
            asked_before(&i, "design the poster");
            let r = ask_mia(&i).await;
            let (q, _) = vilago_core::Questions::open(&i.home)
                .unwrap()
                .find_ref(&r)
                .unwrap()
                .expect("her request");
            let (said, taken) = crate::questions::decided(
                &i.home,
                &i.st,
                &i.agent("cm3").0.key(),
                &q,
                allow,
                false,
            )
            .unwrap();
            assert!(taken, "{said}");
            assert_eq!(said, want);
        }
    }

    /// **The card names agents as the room does, and a rename is every
    /// mention of it** (#1330; deploy's review of #1331, N1): the line above
    /// the card says "Yuki's Unu - cj1 asks Tri - cm3", and so does the card,
    /// its buttons and what is said after a standing yes.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_card_names_agents_as_the_room_does_and_follows_a_rename() {
        let i = install("asks-names").await;
        let mut humans = i.st.registry.clone();
        assert!(humans.rename(&AgentId("cm3".into()), Some("Poster".into())));
        let a = WorkAsk {
            task: vilago_core::TaskId("t1".into()),
            for_whom: HumanId("yuki".into()),
            by: i.agent("cj1").0.key(),
            title: "design the poster".into(),
            note: None,
            pointer: "x.md".into(),
            three: true,
            envoy_room: None,
        };
        let said = question(&humans, &AgentId("cm3".into()), &a);
        assert!(
            said.starts_with("Yuki's Unu - cj1 asks Poster - cm3 to do this, for Yuki:"),
            "{said}"
        );
        assert!(said.contains("Poster - cm3 is sent exactly this"), "{said}");
        assert!(said.contains("\n1 - Let Poster - cm3 do it\n"), "{said}");
        assert!(
            said.ends_with(
                "\n3 - Let Poster - cm3 do it, and let Yuki's requests come to Poster - cm3 \
                 without asking me"
            ),
            "{said}"
        );
        assert_eq!(
            said.matches("cm3").count(),
            said.matches("Poster - cm3").count(),
            "no bare serial: {said}"
        );
        let key = InstanceKey::new("mia", "cm3");
        let stood = stand(&i.home, &humans, &key, &a);
        assert!(
            stood.contains("Yuki's requests come to Poster - cm3 without asking you"),
            "{stood}"
        );
    }

    /// **An envoy's hand-off is asked as nobody's request** (#971 M5; Yuki,
    /// 2026-10-23): Yuki is told it comes with none of his authority, not
    /// that it is for him.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoys_hand_off_is_asked_as_nobodys_request() {
        let i = install("asks-envoy").await;
        let mut humans = i.st.registry.clone();
        let by = i.agent("cj1").0.key();
        humans.set_instance_kind(&by, vilago_core::AgentKind::Envoy);
        let a = WorkAsk {
            task: vilago_core::TaskId("t1".into()),
            for_whom: HumanId("yuki".into()),
            by,
            title: "find the receipts".into(),
            note: None,
            pointer: "x.md".into(),
            three: false,
            envoy_room: Some("Trip".into()),
        };
        let said = question(&humans, &AgentId("cj2".into()), &a);
        assert!(
            said.starts_with("Yuki's envoy Unu - cj1 asks Du - cj2 to do this from \"Trip\""),
            "{said}"
        );
        assert!(said.contains("It's nobody's request"), "{said}");
        assert!(!said.contains(", for Yuki"), "{said}");
        // **And what is true of it** (deploy's review of #1224, S1): the
        // group, what cj2 still has, and that seated there it reads the
        // group's messages.
        assert!(said.contains("from \"Trip\""), "{said}");
        assert!(
            said.contains("It still has its workspace and shell"),
            "{said}"
        );
        assert!(said.contains("outsiders' included"), "{said}");
        // Nor only this (deploy's re-review): its notes after, and what it
        // waits on.
        assert!(
            said.contains(
                "with any notes added to it later and the titles of anything it waits on"
            ),
            "{said}"
        );
        assert!(
            !said.contains("nothing else of the chat it came from"),
            "{said}"
        );
    }

    /// **Undone with the card's own button** (#1070 PR 2b): a standing yes
    /// says how to be asked again in the words the card shows, never "take
    /// it back".
    #[tokio::test(flavor = "multi_thread")]
    async fn a_standing_yes_says_how_to_be_asked_again() {
        let i = install("asks-stand-words").await;
        let a = WorkAsk {
            task: vilago_core::TaskId("t1".into()),
            for_whom: HumanId("yuki".into()),
            by: i.agent("cj1").0.key(),
            title: "design the poster".into(),
            note: None,
            pointer: "poster.md".into(),
            three: true,
            envoy_room: None,
        };
        let said = stand(&i.home, &i.st.registry, &i.agent("cm3").0.key(), &a);
        assert!(
            said.contains(
                "To be asked again, tap Ask me each time in the Vilago app in this chat."
            ),
            "{said}"
        );
        assert!(!said.contains("take it back"), "{said}");
    }
}
