//! **The groups `create_group` asks for, made** (#644). Design:
//! `docs/designs/2026-09-30-group-icons.md` §3.
//!
//! The tool records a request; this makes the group on the asking agent's
//! account, with its person and the named agents of that person, gives it
//! its icon while nothing has been said in it, and posts the agent's opening
//! line. dc-core sends nothing for an unpromoted group -- not the members
//! added, not the image (322dd11, `chat.rs:4529-4530` and
//! `add_contact_to_chat_ext`) -- so the opening line is the only message,
//! and it carries both.
//!
//! Run at boot, after each walk and on the tick, as `send_agent_cards` is.
//! Each request is claimed first, so two runs never make two groups for one.

use crate::accounts::AccountMap;
use crate::dc::ChatId;
use crate::dc::ContactId;
use crate::dc::Context;
use crate::dc::Message;
use crate::reading::first_line;
use crate::rooms::find_by_grpid;
use crate::rooms::reach_conv;
use crate::rooms::seat_of;
use crate::state::State;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use vilago_core::grouprequests::{GroupRequests, Request, State as Progress};
use vilago_core::Actor;
use vilago_core::ConvId;
use vilago_core::EventKind;
use vilago_core::Rung;
use vilago_core::Timeline;
use vilago_home::here::Here;

/// **Make every group asked for and not yet claimed.** A request that fails
/// is recorded as failed, and the agent that was asked says why where it was
/// asked; it is not tried again.
pub(crate) async fn make_groups(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let store = GroupRequests::open(home)?;
    for r in store.pending()? {
        if !store.claim(r.seq)? {
            continue;
        }
        let made = make_one(Here::new(home, accounts, st), &store, &r).await;
        settle(accounts, st, &store, &r, made).await?;
    }
    // **Then the agents their own persons said yes to** (#687), on every pass
    // that makes groups: at boot, after a walk and on the tick.
    join_pending(Here::new(home, accounts, st)).await
}

/// **At boot: a request a run left unfinished.** One the harness died in
/// before dc-core gave its group an id may or may not have made one, and
/// making another could leave two; it is failed, and said. One that has the
/// id is finished in that group.
pub(crate) async fn resume_groups(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let store = GroupRequests::open(home)?;
    for (r, state) in store.all()? {
        let Progress::Running { grpid } = state else {
            continue;
        };
        let made = match grpid {
            None => Err(anyhow::anyhow!(
                "the harness stopped while it was making it, before the group had an id"
            )),
            Some(grpid) => finish_in(Here::new(home, accounts, st), &r, &grpid).await,
        };
        settle(accounts, st, &store, &r, made).await?;
    }
    Ok(())
}

/// Record how a request ended, and say a failure where it was asked.
async fn settle(
    accounts: &AccountMap,
    st: &State,
    store: &GroupRequests,
    r: &Request,
    made: Result<()>,
) -> Result<()> {
    match made {
        Ok(()) => {
            store.done(r.seq)?;
            println!("vilago: {} made the group {:?}", r.asked_by.0, r.name);
        }
        Err(e) => {
            let why = format!("{e:#}");
            eprintln!(
                "vilago: {} could not make the group {:?}: {why}",
                r.asked_by.0, r.name
            );
            store.failed(r.seq, &why)?;
            say_it_failed(accounts, st, r, &why).await;
        }
    }
    Ok(())
}

/// The asking agent: its instance and its account.
fn creator<'a>(
    accounts: &'a AccountMap,
    st: &State,
    r: &Request,
) -> Result<(vilago_core::Instance, &'a Context)> {
    let inst = st
        .registry
        .instances
        .iter()
        .find(|i| i.human == r.human && i.agent == r.asked_by)
        .with_context(|| format!("{} is no longer an agent of {}", r.asked_by.0, r.human.0))?
        .clone();
    let ctx = accounts
        .get(&inst.account)
        .with_context(|| format!("{} has no account here", inst.key()))?;
    Ok((inst, ctx))
}

/// **Steps 2 to 4**: the members checked and made known to the creator, the
/// group made and its id recorded at once, the members added; then the rest.
async fn make_one(at: Here<'_>, store: &GroupRequests, r: &Request) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let (inst, ctx) = creator(accounts, st, r)?;
    let person = st
        .registry
        .humans
        .iter()
        .find(|h| h.id == r.human)
        .with_context(|| format!("{} is not a person here", r.human.0))?;
    // **By their key** (#655, D4): the contact holding the key recorded for
    // them, or nothing. A contact found by address could be another key
    // carrying it; an address-only one cannot join an encrypted group anyway
    // (dc-core's `add_contact_to_chat_ext`).
    let Some(them) = crate::rooms::person_contact(ctx, &st.registry, &person.id).await else {
        anyhow::bail!(
            "{} holds no contact with {}'s key, and an encrypted group can hold only \
             contacts with keys",
            r.asked_by.0,
            r.human.0
        );
    };
    let mut members = vec![them];
    // **Other people, contacts first** (#687): each one's card, taken from an
    // agent of theirs that holds their key, onto the creator; dc-core can add
    // only a contact it has a key for.
    for p in &r.people {
        members.push(their_contact(accounts, &st.registry, ctx, p).await?);
    }
    // Each named agent's vCard onto the creator, and the creator's onto each,
    // as `onboarding::group` does: the key is what lets the creator add the
    // agent, and the reverse what lets the agent reach the creator directly.
    // **An envoy whose group is another is left out** (#971 dedicated
    // envoys), and that is said once the group is made.
    let (kept, mut left) = kept_agents(home, st, r, None);
    for a in &kept {
        let other = st
            .registry
            .instances_of(&r.human)
            .into_iter()
            .find(|i| i.agent == *a)
            .with_context(|| format!("{} is no longer one of {}'s agents", a.0, r.human.0))?
            .clone();
        let octx = accounts
            .get(&other.account)
            .with_context(|| format!("{} has no account here", other.key()))?;
        let (on_creator, _) = crate::dc::exchange_cards(ctx, octx).await?;
        let on_creator = on_creator.with_context(|| format!("{}'s card held no contact", a.0))?;
        members.push(on_creator);
    }
    let chat_id = crate::dc::create_group(ctx, &r.name).await?;
    // **Recorded before anything else is done to it**, so a restart from here
    // on finishes this group rather than making another.
    let grpid = crate::dc::chat(ctx, chat_id).await?.grpid.clone();
    store.made(r.seq, &grpid)?;
    for m in members {
        crate::dc::add_to_chat(ctx, chat_id, m).await?;
    }
    println!(
        "vilago: {} made the group {:?} = {grpid}",
        inst.key(),
        r.name
    );
    left.extend(ask_the_others_in(
        home,
        &st.registry,
        &inst,
        r,
        &grpid,
        &kept,
    )?);
    finish(
        home,
        &inst,
        ctx,
        r,
        chat_id,
        &grpid,
        crate::badge::PaintColour::Auto,
    )
    .await?;
    say_left_out(accounts, st, r, &left).await;
    Ok(())
}

/// **`r`'s own agents: those kept, and the names of those left out** (#971
/// dedicated envoys). In a group with someone outside, an envoy whose group
/// is another is left out. `grpid` once the group has one.
fn kept_agents(
    home: &Path,
    st: &State,
    r: &Request,
    grpid: Option<&str>,
) -> (Vec<vilago_core::AgentId>, Vec<String>) {
    let outside = !r.people.is_empty() || !r.others.is_empty();
    let (kept, left): (Vec<_>, Vec<_>) = r.agents.iter().cloned().partition(|a| {
        !outside
            || !crate::envoy_group::left_out(
                home,
                &st.registry,
                &vilago_core::InstanceKey::new(&r.human.0, &a.0),
                grpid,
            )
    });
    (kept, left.into_iter().map(|a| a.0).collect())
}

/// **Who was left out, said where the group was asked for** (#971
/// dedicated envoys), by the agent that made it. A failure is logged.
async fn say_left_out(accounts: &AccountMap, st: &State, r: &Request, names: &[String]) {
    let line = match names {
        [] => return,
        [one] => format!(
            "I left {one} out of {:?}: it's an envoy, and works only in its own group.",
            r.name
        ),
        [rest @ .., last] => format!(
            "I left {} and {last} out of {:?}: each is an envoy, and works only in its own \
             group.",
            rest.join(", "),
            r.name
        ),
    };
    let Ok((inst, ctx)) = creator(accounts, st, r) else {
        return;
    };
    let said = match reach_conv(ctx, &st.registry, &r.conv).await {
        Ok(Some(chat_id)) => crate::dc::send_text(ctx, chat_id, line).await.map(|_| ()),
        Ok(None) => Err(anyhow::anyhow!(
            "{} is not reachable from {}",
            r.conv.0,
            inst.key()
        )),
        Err(e) => Err(e),
    };
    if let Err(e) = said {
        eprintln!(
            "vilago: {} could not say who it left out: {e:#}",
            inst.key()
        );
    }
}

/// **A person's contact, onto the creator** (#687): their vCard, from the
/// first of their agents whose account holds their key, imported.
async fn their_contact(
    accounts: &AccountMap,
    humans: &vilago_core::Humans,
    ctx: &Context,
    person: &vilago_core::HumanId,
) -> Result<ContactId> {
    if let Some(id) = crate::rooms::person_contact(ctx, humans, person).await {
        return Ok(id);
    }
    for i in humans.instances_of(person) {
        let Some(octx) = accounts.get(&i.account) else {
            continue;
        };
        let Some(theirs) = crate::rooms::person_contact(octx, humans, person).await else {
            continue;
        };
        crate::dc::pass_on(octx, theirs, ctx).await?;
        if let Some(id) = crate::rooms::person_contact(ctx, humans, person).await {
            return Ok(id);
        }
    }
    anyhow::bail!(
        "none of {}'s agents holds their key, so they cannot be added to an encrypted group",
        person.0
    )
}

/// **Each other person's agent named, added to the group with no card**
/// (#2038; the person, 25 Nov: "Remove" asking about their agents added to
/// others' groups; #687 asked first): a join recorded as asked of its own
/// person and allowed at once, which [`join_pending`] carries out and tells
/// them of in their one-to-one with it.
///
/// **Another person's envoy whose group is another isn't asked** (#971
/// dedicated envoys): the names of those left out are returned. `kept` is
/// the creator's person's agents in it.
fn ask_the_others_in(
    home: &Path,
    humans: &vilago_core::Humans,
    creator: &vilago_core::Instance,
    r: &Request,
    grpid: &str,
    kept: &[vilago_core::AgentId],
) -> Result<Vec<String>> {
    if r.others.is_empty() {
        return Ok(Vec::new());
    }
    let (asked, left): (Vec<_>, Vec<_>) = r
        .others
        .iter()
        .partition(|k| !crate::envoy_group::left_out(home, humans, k, Some(grpid)));
    let mut members: Vec<String> = std::iter::once(&r.human)
        .chain(&r.people)
        .map(|h| crate::reviews::owner_of(humans, h))
        .collect();
    // **Agents by the names the room shows** (#1330; deploy's review of
    // #1331, N1): "with Yuki, Mia, Unu - j1".
    members.push(humans.shown(&creator.agent));
    members.extend(kept.iter().map(|a| humans.shown(a)));
    let joins = vilago_core::groupjoins::GroupJoins::open(home)?;
    for k in asked {
        let Some(seat) = seat_of(humans, k) else {
            eprintln!("vilago: {k} has no one-to-one with its person to be asked in");
            continue;
        };
        joins.propose_allowed(
            &k.human,
            &k.agent,
            &seat,
            &vilago_core::groupjoins::Join {
                grpid: grpid.to_string(),
                name: r.name.clone(),
                by: creator.key(),
                members: members.clone(),
            },
        )?;
    }
    Ok(left.into_iter().map(|k| k.agent.0.clone()).collect())
}

/// **Add each agent allowed in** (#687; with no card since #2038): its card
/// onto the creator and the creator's onto it, then added by the creator.
/// Said in the group by dc-core's own member-added line, and to its person
/// by the agent itself when nobody was asked ([`told_joined`]).
pub(crate) async fn join_pending(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let joins = vilago_core::groupjoins::GroupJoins::open(home)?;
    for p in joins.pending()? {
        let added = add_one(Here::new(home, accounts, st), &p).await;
        match added {
            Ok(()) => {
                joins.joined(p.request)?;
                println!("vilago: {} joined {:?}", p.agent.0, p.join.name);
                // **Told, once it's in** (#2038): recorded first, so a send
                // that fails isn't repeated.
                if p.with_no_card {
                    let text = told_joined(&st.registry, &p.join);
                    let key = vilago_core::InstanceKey::new(&p.human.0, &p.agent.0);
                    if let Err(e) = crate::asks::tell_in_seat(accounts, st, &key, &text).await {
                        eprintln!(
                            "vilago: {} joined {:?} but couldn't tell {}: {e:#}",
                            p.agent.0, p.join.name, p.human.0
                        );
                    }
                }
            }
            Err(e) => {
                let why = format!("{e:#}");
                eprintln!(
                    "vilago: could not add {} to {:?}: {why}",
                    p.agent.0, p.join.name
                );
                joins.failed(p.request, &why)?;
            }
        }
    }
    Ok(())
}

/// **What the person is told of their agent added to someone's group with
/// no card** (#2038), by that agent: whose group, its name, and who is in it.
pub(crate) fn told_joined(
    humans: &vilago_core::Humans,
    j: &vilago_core::groupjoins::Join,
) -> String {
    let by = crate::reviews::owner_of(humans, &j.by.human);
    let creator = humans.shown(&j.by.agent);
    let name = vilago_core::text::one_line(&j.name, crate::questions::SHOWN_NAME_CHARS);
    let with = match j.members.as_slice() {
        [] => String::new(),
        [one] => format!(", with {one}"),
        [rest @ .., last] => format!(", with {} and {last}", rest.join(", ")),
    };
    format!(
        "{by}'s {creator} added me to their group \"{name}\"{with}. I read and answer there \
         for you. Your agents join other people's groups without asking you; I'll say here \
         each time."
    )
}

async fn add_one(at: Here<'_>, p: &vilago_core::groupjoins::Pending) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let creator = st
        .registry
        .instances
        .iter()
        .find(|i| i.key() == p.join.by)
        .with_context(|| format!("{} is no longer an agent here", p.join.by))?;
    let ctx = accounts
        .get(&creator.account)
        .with_context(|| format!("{} has no account here", creator.key()))?;
    let joining = st
        .registry
        .instances
        .iter()
        .find(|i| i.human == p.human && i.agent == p.agent)
        .with_context(|| format!("{} is no longer {}'s agent", p.agent.0, p.human.0))?;
    // **An envoy whose group is another isn't added** (#971 dedicated
    // envoys): its group may have come after the question was put.
    if crate::envoy_group::left_out(home, &st.registry, &joining.key(), Some(&p.join.grpid)) {
        anyhow::bail!("{} is an envoy, and works only in its own group", p.agent.0);
    }
    let jctx = accounts
        .get(&joining.account)
        .with_context(|| format!("{} has no account here", joining.key()))?;
    let chat_id = find_by_grpid(ctx, &p.join.grpid).await?.with_context(|| {
        format!(
            "the group {:?} is not on {}'s account",
            p.join.name,
            creator.key()
        )
    })?;
    let (id, _) = crate::dc::exchange_cards(ctx, jctx).await?;
    let id = id.with_context(|| format!("{}'s card held no contact", p.agent.0))?;
    crate::dc::add_to_chat(ctx, chat_id, id).await?;
    Ok(())
}

/// A request whose group already has an id: found in the creator's account
/// and finished.
async fn finish_in(at: Here<'_>, r: &Request, grpid: &str) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let (inst, ctx) = creator(accounts, st, r)?;
    let chat_id = find_by_grpid(ctx, grpid)
        .await?
        .with_context(|| format!("the group {grpid} is not on {}'s account", inst.key()))?;
    // A group a run already spoke in is not spoken in again: that line went
    // out, and only the bookkeeping after it was lost.
    if crate::dc::chat(ctx, chat_id).await?.is_promoted() {
        return Ok(());
    }
    // The members added before the stop are added again; dc-core skips one
    // already in the group.
    // The person by their key (#655, D4), and their agents by theirs (D7).
    let mut members: Vec<ContactId> = crate::rooms::person_contact(ctx, &st.registry, &r.human)
        .await
        .into_iter()
        .collect();
    let (kept, _) = kept_agents(home, st, r, Some(grpid));
    for i in st
        .registry
        .instances_of(&r.human)
        .into_iter()
        .filter(|i| kept.contains(&i.agent))
    {
        if let Some(id) = crate::rooms::agent_contact(ctx, i).await {
            members.push(id);
        }
    }
    // The other people too (#687), whose contacts the first run imported,
    // and their agents asked in, which is recorded once per group.
    for p in &r.people {
        members.push(their_contact(accounts, &st.registry, ctx, p).await?);
    }
    for m in members {
        crate::dc::add_to_chat(ctx, chat_id, m).await?;
    }
    ask_the_others_in(home, &st.registry, &inst, r, grpid, &kept)?;
    finish(
        home,
        &inst,
        ctx,
        r,
        chat_id,
        grpid,
        crate::badge::PaintColour::Keep,
    )
    .await
}

/// **Steps 5 and 6**: the icon, while the group is still unpromoted --
/// `Auto`, the least-used colour, for a group just made; `Keep` for one
/// resumed, so it keeps the colour it was painted -- then the opening line,
/// which promotes the group and carries the icon and the members. The line's
/// key is claimed and the line recorded as the creator's, so no member's copy
/// of it starts a round.
async fn finish(
    home: &Path,
    inst: &vilago_core::Instance,
    ctx: &Context,
    r: &Request,
    chat_id: ChatId,
    grpid: &str,
    colour: crate::badge::PaintColour,
) -> Result<()> {
    crate::badge::paint_group(home, ctx, chat_id, grpid, colour, None).await?;
    let msg_id = crate::dc::send_text(ctx, chat_id, r.message.clone()).await?;
    let conv = ConvId(grpid.to_string());
    let msg = Message::load_from_db(ctx, msg_id).await?;
    let key = crate::serve::message_key(&conv, &msg, &inst.address);
    crate::serve::dedupe(home).update(|d| d.claim(key))?;
    let timeline = Timeline::open(home, &conv)?;
    let me = inst.key();
    let turn = timeline.append(
        Actor::Agent {
            instance: me.clone(),
        },
        None,
        EventKind::TurnOutcome {
            instance: me.clone(),
            reply: Some(r.message.clone()),
            ok: true,
            note: None,
            usage: None,
        },
    )?;
    timeline.append(
        Actor::Agent {
            instance: me.clone(),
        },
        Some(turn.seq),
        EventKind::Delivery {
            to: r.human.0.clone(),
            // A message in a new chat its person asked for.
            rung: Rung::Read,
            summary: first_line(&r.message),
        },
    )?;
    Ok(())
}

/// **A request that failed is said where it was asked**, by the agent that
/// promised the group: otherwise it goes on telling its person to look for
/// one, as an Agent Config card's refusal once did (#499).
async fn say_it_failed(accounts: &AccountMap, st: &State, r: &Request, why: &str) {
    let Ok((inst, ctx)) = creator(accounts, st, r) else {
        return;
    };
    let said = match reach_conv(ctx, &st.registry, &r.conv).await {
        Ok(Some(chat_id)) => crate::dc::send_text(
            ctx,
            chat_id,
            format!("I could not make the group {:?}: {why}", r.name),
        )
        .await
        .map(|_| ()),
        Ok(None) => Err(anyhow::anyhow!(
            "{} is not reachable from {}",
            r.conv.0,
            inst.key()
        )),
        Err(e) => Err(e),
    };
    if let Err(e) = said {
        eprintln!(
            "vilago: {} could not say its group failed: {e:#}",
            inst.key()
        );
    }
}

#[cfg(test)]
mod made {
    use super::*;
    use crate::hermetic::{address, Install};
    use deltachat::chat;
    use std::sync::Arc;
    use vilago_core::{AgentId, HumanId, TurnId};
    use vilago_tools::{Outcome, Registry, Requester};

    fn ctx_in(
        i: &Install,
        agent: &str,
        requester: Requester,
        conv: &ConvId,
    ) -> vilago_tools::ToolCtx {
        i.tool_ctx(agent, requester, conv, None)
    }

    fn seat(_: &Install, agent: &str) -> ConvId {
        ConvId::direct(&address(agent), &address("yuki"))
    }

    async fn addresses_in(ctx: &Context, chat: ChatId) -> Vec<String> {
        let mut out = Vec::new();
        for c in chat::get_chat_contacts(ctx, chat).await.unwrap() {
            if c == ContactId::SELF {
                continue;
            }
            let addr = deltachat::contact::Contact::get_by_id(ctx, c)
                .await
                .unwrap()
                .get_addr()
                .to_string();
            out.push(addr);
        }
        out.sort();
        out
    }

    /// Yuki with vp1 and his envoy ve1; Sam with vq1 and his envoy vq2.
    async fn with_envoys(tag: &str) -> Install {
        let mut i = Install::new(tag, &[("yuki", &["vp1", "ve1"]), ("sam", &["vq1", "vq2"])]).await;
        for x in
            i.st.registry
                .instances
                .iter_mut()
                .filter(|x| ["ve1", "vq2"].contains(&x.agent.0.as_str()))
        {
            x.kind = vilago_core::AgentKind::Envoy;
        }
        crate::state::save_state(&i.home, &i.st).unwrap();
        i.answer_with(|_, _| {
            Arc::new(crate::hermetic::Says::new("an agent's answer"))
                as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        i
    }

    /// **An envoy with a group isn't put in another with outsiders** (#971
    /// dedicated envoys): Yuki's ve1, whose group is Trip, is left out of a
    /// new group with Sam, and vp1 says so where it was asked; Sam's vq2,
    /// whose group is elsewhere too, isn't asked in.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_with_a_group_is_left_out_of_a_new_one_and_that_is_said() {
        let i = with_envoys("group-envoy-left-out").await;
        crate::envoy_group::claim(
            &i.home,
            &vilago_core::InstanceKey::new("yuki", "ve1"),
            "trip",
        )
        .unwrap();
        crate::envoy_group::claim(
            &i.home,
            &vilago_core::InstanceKey::new("sam", "vq2"),
            "sams",
        )
        .unwrap();
        // Yuki's chat with vp1, where it is asked, is on vp1's account.
        let seat_chat = i.one_to_one("yuki", "vp1").await;
        i.says("yuki", seat_chat, "make a group with Sam").await;
        i.deliver().await;
        let asked = Registry::standard().call(
            &ctx_in(&i, "vp1", Requester::Owner, &seat(&i, "vp1")),
            "create_group",
            &serde_json::json!({
                "name": "Hikes", "people": ["Sam"], "agents": ["ve1", "vq2"], "message": "Hello."
            }),
        );
        assert!(
            !asked.text().contains("so no group was made"),
            "{}",
            asked.text()
        );
        make_groups(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let (_, vp1) = i.agent("vp1");
        let lines = std::fs::read_to_string(i.home.join("grouprequests.jsonl")).unwrap();
        let grpid = lines
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .find(|v| v["event"] == "made")
            .and_then(|v| v["grpid"].as_str().map(str::to_string))
            .expect("the group made");
        let chat_id = find_by_grpid(&vp1, &grpid).await.unwrap().unwrap();
        assert_eq!(
            addresses_in(&vp1, chat_id).await,
            [address("sam"), address("yuki")],
            "ve1 is in Hikes"
        );
        let joins = vilago_core::groupjoins::GroupJoins::open(&i.home).unwrap();
        assert!(
            joins.waiting(&AgentId("vq2".into())).unwrap().is_none(),
            "vq2 was asked in"
        );
        i.deliver().await;
        let said = i.texts("yuki", seat_chat).await;
        assert!(
            said.iter().any(|t| t
                == "I left ve1 and vq2 out of \"Hikes\": each is an envoy, and works only in \
                    its own group."),
            "{said:?}"
        );
    }

    /// **And one asked in before it had a group elsewhere is refused at the
    /// add**: vq2's join, proposed and said yes to, fails once its group is
    /// another.
    #[tokio::test(flavor = "multi_thread")]
    async fn another_persons_envoy_whose_group_came_after_the_yes_isnt_added() {
        let i = with_envoys("group-envoy-join").await;
        let (vp1, vp1c) = i.agent("vp1");
        let g = i.group("yuki", "Hikes", &["vp1", "sam"]).await;
        i.says("yuki", g, "hello").await;
        i.deliver().await;
        let grpid = crate::dc::chat(i.person("yuki"), g).await.unwrap().grpid;
        assert!(find_by_grpid(&vp1c, &grpid).await.unwrap().is_some());
        let joins = vilago_core::groupjoins::GroupJoins::open(&i.home).unwrap();
        let seat = seat_of(&i.st.registry, &vilago_core::InstanceKey::new("sam", "vq2")).unwrap();
        let seq = joins
            .propose(
                &HumanId("sam".into()),
                &AgentId("vq2".into()),
                &seat,
                &vilago_core::groupjoins::Join {
                    grpid: grpid.clone(),
                    name: "Hikes".into(),
                    by: vp1.key(),
                    members: vec!["Yuki".into(), "Sam".into(), "vp1".into()],
                },
            )
            .unwrap();
        // Put to Sam and said yes to, as `ask_questions` and
        // `questions::try_answer` record it.
        joins.asked(seq, 1).unwrap();
        joins
            .answer(seq, &HumanId("sam".into()), true)
            .unwrap()
            .expect("Sam's yes");
        // Then vq2 gets a group of its own elsewhere.
        crate::envoy_group::claim(
            &i.home,
            &vilago_core::InstanceKey::new("sam", "vq2"),
            "sams",
        )
        .unwrap();
        join_pending(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let chat_id = find_by_grpid(&vp1c, &grpid).await.unwrap().unwrap();
        assert!(
            !addresses_in(&vp1c, chat_id).await.contains(&address("vq2")),
            "vq2 was added"
        );
    }

    /// **Sam is added after his contact is taken from his own agent, and
    /// his agent at once, with no card** (#2038; #687 asked Sam first). vp1
    /// holds no contact for Sam, so his card comes from vq1's account; vq1 is
    /// added by vp1 on the same pass, nothing is put to Sam, and vq1 tells
    /// him in his chat with it whose group it is and who is there.
    #[tokio::test(flavor = "multi_thread")]
    async fn sam_is_added_after_his_contact_and_his_agent_at_once_and_told() {
        let mut i = Install::new("group-people", &[("yuki", &["vp1"]), ("sam", &["vq1"])]).await;
        i.answer_with(|_, _| {
            Arc::new(crate::hermetic::Says::new("an agent's answer"))
                as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let (_, vp1) = i.agent("vp1");
        let sam = HumanId("sam".into());
        if let Some(id) = crate::rooms::person_contact(&vp1, &i.st.registry, &sam).await {
            deltachat::contact::Contact::delete(&vp1, id).await.unwrap();
        }
        assert!(
            crate::rooms::person_contact(&vp1, &i.st.registry, &sam)
                .await
                .is_none(),
            "vp1 holds no contact for Sam"
        );
        let asked = Registry::standard().call(
            &ctx_in(&i, "vp1", Requester::Owner, &seat(&i, "vp1")),
            "create_group",
            &serde_json::json!({
                "name": "Family", "people": ["Sam"], "agents": ["vq1"], "message": "Hello, family."
            }),
        );
        assert!(
            asked
                .text()
                .contains("Each of vq1 is added at once, and its own person is told"),
            "{}",
            asked.text()
        );
        make_groups(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let lines = std::fs::read_to_string(i.home.join("grouprequests.jsonl")).unwrap();
        let grpid = lines
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .find(|v| v["event"] == "made")
            .and_then(|v| v["grpid"].as_str().map(str::to_string))
            .expect("the group made");
        let chat_id = find_by_grpid(&vp1, &grpid).await.unwrap().unwrap();
        assert_eq!(
            addresses_in(&vp1, chat_id).await,
            [address("sam"), address("vq1"), address("yuki")],
            "Sam, and his agent with no card"
        );
        let joins = vilago_core::groupjoins::GroupJoins::open(&i.home).unwrap();
        assert!(joins.waiting(&AgentId("vq1".into())).unwrap().is_none());
        assert!(joins.pending().unwrap().is_empty(), "carried out");
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
        assert!(
            vilago_core::Questions::open(&i.home)
                .unwrap()
                .waiting(&AgentId("vq1".into()))
                .unwrap()
                .is_empty(),
            "a card put to Sam"
        );
        let dm = i.one_to_one("sam", "vq1").await;
        let told = i.texts("sam", dm).await;
        assert!(
            told.iter().any(|t| t
                == "Yuki's Unu - vp1 added me to their group \"Family\", with Yuki, Sam and \
                    Unu - vp1. I read and answer there for you. Your agents join other people's \
                    groups without asking you; I'll say here each time."),
            "{told:?}"
        );
    }

    /// **An agent by the name the room shows it under, in either order**
    /// (#1299; deploy's review H3): `Du - vg2` as names are shown, `vg2 - Du`
    /// as they were, and a name with digits in it, which reads like a serial.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_tool_takes_an_agent_by_its_shown_name_in_either_order() {
        let mut i = Install::new("group-tool-names", &[("yuki", &["vg1", "vg2", "vg3"])]).await;
        assert!(i
            .st
            .registry
            .rename(&AgentId("vg3".into()), Some("Area51".into())));
        let conv = seat(&i, "vg1");
        for (n, (written, serial)) in [
            ("vg2", "vg2"),
            ("Du - vg2", "vg2"),
            ("vg2 - Du", "vg2"),
            ("Area51 - vg3", "vg3"),
            ("vg3 - Area51", "vg3"),
        ]
        .into_iter()
        .enumerate()
        {
            let out = Registry::standard().call(
                &ctx_in(&i, "vg1", Requester::Owner, &conv),
                "create_group",
                &serde_json::json!({"name": format!("G{n}"), "agents": [written], "message": "x"}),
            );
            assert!(
                out.text()
                    .contains(&format!("you, your person and {serial} in it")),
                "{written}: {}",
                out.text()
            );
        }
    }

    /// **The tool takes only the person's own agents, a name, and a line
    /// with no @-mentions**, and records one request per turn and name.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_tool_records_a_request_and_refuses_what_it_cannot_make() {
        let i = Install::new(
            "group-tool",
            &[("yuki", &["vg1", "vg2"]), ("sam", &["vs1"])],
        )
        .await;
        let conv = seat(&i, "vg1");
        let call = |args: serde_json::Value| {
            Registry::standard().call(
                &ctx_in(&i, "vg1", Requester::Owner, &conv),
                "create_group",
                &args,
            )
        };
        let said = |o: Outcome| o.text().to_string();
        let ok = said(call(serde_json::json!({
            "name": "  Garden\nplans ", "agents": ["VG2", "vg1"], "message": "Here we plan the garden."
        })));
        assert!(ok.contains("make the group \"Garden plans\""), "{ok}");
        assert!(ok.contains("you, your person and vg2"), "{ok}");
        // **Sam, named, and his agent asked in** (#687).
        let with_sam = said(call(serde_json::json!({
            "name": "Family", "people": ["Sam"], "agents": ["vg2", "vs1"], "message": "Hello all."
        })));
        assert!(
            with_sam.contains("you, your person, Sam and vg2"),
            "{with_sam}"
        );
        assert!(
            with_sam.contains("Each of vs1 is added at once"),
            "{with_sam}"
        );
        for (args, says) in [
            (
                serde_json::json!({"name": "", "message": "x"}),
                "needs a name",
            ),
            (
                serde_json::json!({"name": "G", "message": " "}),
                "needs an opening line",
            ),
            (
                serde_json::json!({"name": "G", "agents": ["vs1"], "message": "x"}),
                "sam is not in `people`",
            ),
            (
                serde_json::json!({"name": "G", "people": ["Nobody"], "message": "x"}),
                "\"Nobody\" is nobody on this install",
            ),
            (
                serde_json::json!({"name": "G", "message": "ask @vg2 first"}),
                "@vg2",
            ),
        ] {
            let got = said(call(args.clone()));
            assert!(got.contains(says), "{args}: {got}");
        }
        // **Another person's agent without that person is refused**, not
        // answered (#684).
        let without_sam = call(serde_json::json!({"name": "G", "agents": ["vs1"], "message": "x"}));
        assert!(
            matches!(without_sam, Outcome::Refused { .. }),
            "{without_sam:?}"
        );
        // Not the person: refused by the tool's authority.
        let other = Registry::standard().call(
            &ctx_in(
                &i,
                "vg1",
                Requester::Other {
                    address: address("sam"),
                    party: None,
                },
                &conv,
            ),
            "create_group",
            &serde_json::json!({"name": "G", "message": "x"}),
        );
        assert!(matches!(other, Outcome::Refused { .. }), "{}", other.text());
        let pending = GroupRequests::open(&i.home).unwrap().pending().unwrap();
        assert_eq!(pending.len(), 2, "Garden and Family: {pending:?}");
        assert_eq!(pending[0].name, "Garden plans");
        assert_eq!(
            pending[0].agents,
            [AgentId("vg2".into())],
            "the creator is not named twice"
        );
        assert!(pending[0].people.is_empty() && pending[0].others.is_empty());
        assert_eq!(pending[1].people, [HumanId("sam".into())]);
        assert_eq!(
            pending[1].others,
            [vilago_core::InstanceKey::new("sam", "vs1")],
            "Sam's agent, to be asked in"
        );
        assert_eq!(pending[1].agents, [AgentId("vg2".into())], "Yuki's own");
    }

    /// **The group is made with the person and the named agents, its icon
    /// set before anything is said, and one message: the opening line**
    /// (#644). The line's key is claimed and on the timeline as the
    /// creator's, so no member's copy starts a round; and it reaches the
    /// person with the icon.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_is_made_with_its_icon_and_one_message() {
        let i = Install::new("group-made", &[("yuki", &["vg1", "vg2", "vg3"])]).await;
        let store = GroupRequests::open(&i.home).unwrap();
        store
            .request(
                &HumanId("yuki".into()),
                &AgentId("vg1".into()),
                &seat(&i, "vg1"),
                &TurnId::generated("t"),
                "Garden",
                &[AgentId("vg2".into())],
                "Here we plan the garden: Yuki, vg2 and me.",
            )
            .unwrap();
        let (_, vg1) = i.agent("vg1");
        let before = i.sent_from(&vg1).await;
        make_groups(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();

        let (r, state) = store.all().unwrap().remove(0);
        assert_eq!(state, Progress::Done, "{r:?}");
        let lines = std::fs::read_to_string(i.home.join("grouprequests.jsonl")).unwrap();
        let grpid = lines
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .find(|v| v["event"] == "made")
            .and_then(|v| v["grpid"].as_str().map(str::to_string))
            .expect("the id recorded");
        let chat_id = find_by_grpid(&vg1, &grpid).await.unwrap().unwrap();
        assert_eq!(
            addresses_in(&vg1, chat_id).await,
            [address("vg2"), address("yuki")]
        );
        let chat = chat::Chat::load_from_db(&vg1, chat_id).await.unwrap();
        assert_eq!(chat.get_name(), "Garden");
        assert!(
            chat.get_profile_image(&vg1).await.unwrap().is_some(),
            "the icon"
        );
        assert_eq!(
            i.sent_from(&vg1).await - before,
            1,
            "one message: the opening line"
        );

        let conv = ConvId(grpid.clone());
        let timeline = Timeline::open(&i.home, &conv).unwrap();
        let events = timeline.read_all().unwrap();
        assert!(
            events.iter().any(
                |e| matches!(&e.kind, EventKind::TurnOutcome { reply: Some(t), .. }
                if t.starts_with("Here we plan the garden"))
            ),
            "{events:?}"
        );
        let mid = Message::load_from_db(
            &vg1,
            chat::get_chat_msgs(&vg1, chat_id)
                .await
                .unwrap()
                .into_iter()
                .filter_map(|it| match it {
                    chat::ChatItem::Message { msg_id } => Some(msg_id),
                    _ => None,
                })
                .next_back()
                .unwrap(),
        )
        .await
        .unwrap()
        .rfc724_mid()
        .to_string();
        assert!(
            !crate::serve::dedupe(&i.home)
                .update(|d| d.claim(format!("{conv}|{mid}")))
                .unwrap(),
            "the line's key is already claimed"
        );

        i.deliver().await;
        let yuki = i.person("yuki");
        let theirs = find_by_grpid(yuki, &grpid)
            .await
            .unwrap()
            .expect("reached Yuki");
        assert!(
            chat::Chat::load_from_db(yuki, theirs)
                .await
                .unwrap()
                .get_profile_image(yuki)
                .await
                .unwrap()
                .is_some(),
            "with its icon"
        );
    }

    /// **A person whose key the creating agent does not hold is refused**,
    /// with the reason, said where it was asked: the group is made with the
    /// contact holding their recorded key (#655, D4), and dc-core takes only
    /// key-contacts into an encrypted group.
    ///
    /// This test used to make Yuki's first recorded address one the agent held
    /// no key for. The agent now finds Yuki by his key under any address he
    /// has had, so that no longer refuses; what refuses is a recorded key it
    /// does not hold -- a new key the operator bound before any message from
    /// it arrived.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_person_whose_key_the_creator_does_not_hold_is_refused_and_told() {
        let mut i = Install::new("group-no-key", &[("yuki", &["vg4"])]).await;
        let (_, vg4) = i.agent("vg4");
        let room = i.group("yuki", "plans", &["vg4"]).await;
        i.says("yuki", room, "hello").await;
        i.deliver().await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), room)
            .await
            .unwrap()
            .grpid;
        let conv = ConvId(grpid.clone());
        i.st.registry.humans[0].fingerprints =
            vec!["F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0".into()];
        let store = GroupRequests::open(&i.home).unwrap();
        store
            .request(
                &HumanId("yuki".into()),
                &AgentId("vg4".into()),
                &conv,
                &TurnId::generated("t"),
                "Garden",
                &[],
                "Here.",
            )
            .unwrap();
        make_groups(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        assert_eq!(store.all().unwrap()[0].1, Progress::Failed);
        let chat_id = find_by_grpid(&vg4, &grpid)
            .await
            .unwrap()
            .expect("vg4's copy of the room");
        let mut said = Vec::new();
        for it in chat::get_chat_msgs(&vg4, chat_id).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = it {
                said.push(
                    Message::load_from_db(&vg4, msg_id)
                        .await
                        .unwrap()
                        .get_text(),
                );
            }
        }
        assert!(
            said.iter().any(|t| t.contains("could not make the group")
                && t.contains("holds no contact with yuki's key")),
            "{said:?}"
        );
    }

    /// **At boot, a run that stopped before the group had an id fails, and
    /// one that stopped after it finishes in that group** -- never a second
    /// group.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stopped_run_fails_or_finishes_in_its_own_group() {
        let i = Install::new("group-resume", &[("yuki", &["vg5", "vg6"])]).await;
        let store = GroupRequests::open(&i.home).unwrap();
        let ask = |name: &str| {
            store
                .request(
                    &HumanId("yuki".into()),
                    &AgentId("vg5".into()),
                    &seat(&i, "vg5"),
                    &TurnId::generated("t"),
                    name,
                    &[AgentId("vg6".into())],
                    "Here we are.",
                )
                .unwrap()
        };
        let early = ask("Early");
        assert!(store.claim(early).unwrap());
        let late = ask("Late");
        assert!(store.claim(late).unwrap());
        let (_, vg5) = i.agent("vg5");
        let chat_id = chat::create_group(&vg5, "Late").await.unwrap();
        let grpid = chat::Chat::load_from_db(&vg5, chat_id)
            .await
            .unwrap()
            .grpid
            .clone();
        store.made(late, &grpid).unwrap();
        resume_groups(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let states: Vec<Progress> = store.all().unwrap().into_iter().map(|(_, s)| s).collect();
        assert_eq!(states, [Progress::Failed, Progress::Done]);
        assert_eq!(
            addresses_in(&vg5, chat_id).await,
            [address("vg6"), address("yuki")],
            "finished in the group it had"
        );
        assert!(chat::Chat::load_from_db(&vg5, chat_id)
            .await
            .unwrap()
            .is_promoted());
    }
}

/// **`introduce` reaches a group that is in no room list** (#644): one an
/// agent made, or a person made in the app. It used to look the group up in
/// `st.rooms`, which holds only `vilago group`'s rooms, so `create_agent
/// room=true` in any other group failed with "the room it was asked in".
#[cfg(test)]
mod introduced {
    use super::*;
    use crate::hermetic::{Install, Says};
    use deltachat::chat;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_agent_is_introduced_in_a_group_made_in_the_app() {
        let mut i = Install::new("introduce-app-group", &[("yuki", &["vg7", "vg8"])]).await;
        i.answer_with(|_, _| {
            std::sync::Arc::new(Says::new("Hello, I am vg8, here for the patio."))
                as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let chat = i.group("yuki", "Patio", &["vg7", "vg8"]).await;
        i.says("yuki", chat, "welcome").await;
        i.deliver().await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), chat)
            .await
            .unwrap()
            .grpid;
        assert!(
            crate::state::devrig(&i.home)
                .load()
                .rooms
                .iter()
                .all(|r| r.grpid != grpid),
            "in no room list"
        );
        let req = vilago_core::Pending {
            kind: vilago_core::AgentKind::Agent,
            seq: 2,
            proposal: 1,
            human: vilago_core::HumanId("yuki".into()),
            asked_by: vilago_core::AgentId("vg7".into()),
            conv: ConvId(grpid.clone()),
            purpose: "the patio".into(),
            provider: None,
            model: None,
            room: true,
            persona: Default::default(),
            job: None,
            card: None,
            request: None,
            row: None,
        };
        let key = i.agent("vg8").0.key();
        crate::provision::introduce(&i.home, i.agents_manager(), &i.st, &key, &req, None)
            .await
            .expect("introduced");
        let (_, vg8) = i.agent("vg8");
        let theirs = find_by_grpid(&vg8, &grpid).await.unwrap().unwrap();
        let mut said = Vec::new();
        for it in chat::get_chat_msgs(&vg8, theirs).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = it {
                let m = Message::load_from_db(&vg8, msg_id).await.unwrap();
                if m.get_from_id() == ContactId::SELF {
                    said.push(m.get_text());
                }
            }
        }
        assert_eq!(said, ["Hello, I am vg8, here for the patio."]);
    }
}
