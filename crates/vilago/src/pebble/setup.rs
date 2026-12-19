//! **The ring in Setup, harness side** (#1023,
//! `docs/designs/2026-10-18-pebble-ring-lld.md` §2-3): the Board's
//! `pebble.*` acts from a person's own seat card -- Connect, New link,
//! Disconnect, which agent -- and the `pebble` facts it draws its row from.
//!
//! **The link goes as a chat line, never on the card.** Card facts are sent
//! again on every refresh and kept in the card's history; a line in the
//! person's chat is one copy, deleted for everyone once the ring has used it
//! or it is replaced. It is never recorded in a timeline, so no turn sees it.

use anyhow::Result;
use std::path::Path;
use vilago_core::{AgentId, HumanId};

use super::{door, link, note};
use crate::accounts::AccountMap;
use crate::dc::{Context, MsgId};

/// What the card is answered when the install has no door.
pub(crate) const NO_DOOR: &str = "The ring isn't set up on this install.";

/// **One of the Board's `pebble.*` acts**, from `person`'s own seat card
/// `card` (the caller checked it is theirs), answered there as
/// `pebble.result`.
pub(crate) async fn act(
    home: &Path,
    accounts: &AccountMap,
    ctx: &Context,
    card: MsgId,
    registry: &vilago_core::Humans,
    person: &HumanId,
    p: &serde_json::Value,
) -> Result<()> {
    let request = p["request"].clone();
    let answer = |ok: bool, said: &str| {
        serde_json::json!({"v": 1, "kind": "pebble.result", "request": request.clone(),
            "ok": ok, "said": said})
    };
    let Some(url) = door::opened(home) else {
        return crate::cards::post(home, ctx, card, answer(false, NO_DOOR), None).await;
    };
    let named = p["agent"].as_str().map(|a| AgentId(a.to_string()));
    if let Some(a) = &named {
        if !registry.instances_of(person).iter().any(|i| &i.agent == a) {
            return crate::cards::post(
                home,
                ctx,
                card,
                answer(false, "That agent isn't yours."),
                None,
            )
            .await;
        }
        // **Not an envoy** (#971 PR 3a): a ring note is its person speaking,
        // and an envoy keeps nothing of its person's.
        if registry.is_envoy(&vilago_core::InstanceKey::new(&person.0, &a.0)) {
            return crate::cards::post(
                home,
                ctx,
                card,
                answer(false, "An envoy can't take your ring's notes."),
                None,
            )
            .await;
        }
    }
    match p["kind"].as_str().unwrap_or("") {
        "pebble.connect" | "pebble.renew" => {
            let (token, old) = link::make(home, person, named.as_ref(), vilago_core::now())?;
            delete(accounts, person, old).await;
            let chosen = link::of(home, person).and_then(|l| l.agent).map(AgentId);
            let to = note::agent_for(registry, person, chosen.as_ref())
                .map(|i| i.agent.0.clone())
                .unwrap_or_default();
            let chat = crate::dc::Message::load_from_db(ctx, card)
                .await?
                .get_chat_id();
            let line = format!(
                "Your ring's link. Paste it into the Pebble app as its webhook URL. Anyone \
                 with it can talk to {to} as you. I'll delete this message once your ring's \
                 test comes through.\n\n{url}/pebble/{token}"
            );
            let sent = crate::dc::send_text(ctx, chat, line).await?;
            link::set_message(home, person, Some((ctx.get_id(), sent.to_u32())))?;
            println!("vilago: a ring link was made for {}", person.0);
            crate::cards::post(home, ctx, card, answer(true, ""), None).await
        }
        "pebble.disconnect" => {
            if let Some(l) = link::remove(home, person)? {
                delete(accounts, person, l.message).await;
            }
            println!("vilago: {}'s ring link was ended", person.0);
            crate::cards::post(home, ctx, card, answer(true, ""), None).await
        }
        "pebble.agent" => {
            let ok = match &named {
                Some(a) => link::set_agent(home, person, a)?,
                None => false,
            };
            let said = if ok { "" } else { "Connect your ring first." };
            crate::cards::post(home, ctx, card, answer(ok, said), None).await
        }
        _ => Ok(()),
    }
}

/// A link message, deleted for everyone from the account it was sent on.
async fn delete(accounts: &AccountMap, person: &HumanId, message: Option<(u32, u32)>) {
    let Some((account, msg)) = message else {
        return;
    };
    let Some(ctx) = accounts.get(&account) else {
        return;
    };
    if let Err(e) = crate::dc::delete_messages(ctx, &[MsgId::new(msg)], true).await {
        eprintln!(
            "vilago: {}'s old ring link message was not deleted: {e:#}",
            person.0
        );
    }
}

/// **What the card's Setup row is drawn from**: whether this install has a
/// door, whether `person` has a link, the agent their notes go to, when the
/// ring was last heard from and whether a test has come. Never the token.
pub(crate) fn facts(
    home: &Path,
    registry: &vilago_core::Humans,
    person: &HumanId,
) -> serde_json::Value {
    let l = link::of(home, person);
    let chosen = l.as_ref().and_then(|l| l.agent.clone()).map(AgentId);
    let agent = note::agent_for(registry, person, chosen.as_ref()).map(|i| i.agent.0.clone());
    serde_json::json!({
        "available": door::opened(home).is_some(),
        "on": l.is_some(),
        "agent": agent,
        "heard": l.as_ref().and_then(|l| l.heard),
        "tested": l.as_ref().is_some_and(|l| l.tested),
    })
}
