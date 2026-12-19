//! **Who holds which key** (#655), kept in the registry: each person's key
//! learned at boot when none is recorded, each agent's read from its own
//! account, and a person's new address followed when their key arrives on
//! it. Moved here from `work.rs` (#685), which runs work and does not need
//! them.

use crate::dc::Accounts;
use crate::dc::Context;
use crate::dc::Message;
use crate::dc::MsgId;
use crate::state::save_state;
use crate::state::State;
use anyhow::Result;
use std::path::Path;
use vilago_core::InstanceKey;

/// **The sender of `msg`, followed by their key**: when a known person's key
/// now carries an address the registry does not have first, that address is
/// put first (`Humans::follow_key`) and `state.json` written, before the walk
/// that composes a turn from it. `learn_keys` binds a key to a known address
/// at boot; this is the other direction, and it has to run on the message
/// itself, or the first message after a move is still a stranger's.
///
/// On the loop, which is the one writer of `State`. Two local reads per
/// message; `st` is changed, and cloned for that, only when an address has
/// moved.
pub(crate) async fn follow_the_sender(
    home: &Path,
    ctx: &Context,
    msg_id: MsgId,
    st: &mut std::sync::Arc<State>,
) {
    let from = match Message::load_from_db(ctx, msg_id).await {
        Ok(m) => m.get_from_id(),
        Err(_) => return,
    };
    if from.is_special() {
        return;
    }
    let Ok(contact) = crate::dc::Contact::get_by_id(ctx, from).await else {
        return;
    };
    let Some(fp) = contact.fingerprint().map(|f| f.hex()) else {
        return;
    };
    let addr = contact.get_addr().to_string();
    match st.registry.following(&fp, &addr) {
        vilago_core::Follow::Moved { .. } => {}
        vilago_core::Follow::TakenBy { human, by, addr } => {
            eprintln!(
                "vilago: {}'s key now carries {addr}, which is {}'s: not followed",
                human.0, by.0
            );
            return;
        }
        _ => return,
    }
    if let vilago_core::Follow::Moved { human, from, to } =
        std::sync::Arc::make_mut(st).registry.follow_key(&fp, &addr)
    {
        println!(
            "vilago: {} now sends from {to} with the same key (was {}); it is their \
             address from here",
            human.0,
            from.as_deref().unwrap_or("none")
        );
        if let Err(e) = save_state(home, st) {
            eprintln!("vilago: {}'s new address was not written: {e:#}", human.0);
        }
    }
}

/// **A key for each person recorded with none** (#655), at boot: an install
/// from before pairing recorded the key (`onboarding::joined_from`).
///
/// **A person who has a key is left alone.** This used to look every person's
/// addresses up on every agent account, at every boot, and add whatever key
/// dc-core returned -- the contact whose latest Date header was newest, which
/// another key carrying their address can be -- to the keys they had. A new
/// key is the operator's to bind (`vilago bind-key`).
///
/// For a person with none, every key-contact carrying one of their addresses
/// is listed on every agent account ([`crate::rooms::keys_at`]), and a key is
/// bound only when exactly one appears across all of them. More than one is
/// a person this cannot tell from somebody else: nothing is bound, and the
/// log says so and names the command.
pub(crate) async fn learn_keys(accounts: &Accounts, st: &mut State) -> Result<bool> {
    let mut changed = false;
    let keyless: Vec<(vilago_core::HumanId, Vec<String>)> = st
        .registry
        .humans
        .iter()
        .filter(|h| h.fingerprints.is_empty())
        .map(|h| (h.id.clone(), h.addresses.clone()))
        .collect();
    for (id, addrs) in &keyless {
        let mut seen: Vec<String> = Vec::new();
        for inst in &st.registry.instances {
            let Some(ctx) = accounts.get_account(inst.account) else {
                continue;
            };
            for addr in addrs {
                for fp in crate::rooms::keys_at(&ctx, addr).await {
                    if !seen.contains(&fp) {
                        seen.push(fp);
                    }
                }
            }
        }
        match seen.as_slice() {
            [] => {}
            [fp] => {
                if st.registry.note_key(id, fp, "") {
                    println!("vilago: bound {} to their key", id.0);
                    changed = true;
                }
            }
            more => eprintln!(
                "vilago: {} has no key recorded and {} keys carry their addresses, so \
                 none was bound. `vilago bind-key {} <fingerprint>` binds theirs.",
                id.0,
                more.len(),
                id.0
            ),
        }
    }
    Ok(changed)
}

/// **The key each of this install's agents signs with** (#655, D7), read at
/// boot from the agent's own account. That account is the authority for its
/// key, so whatever it holds replaces what was recorded. An install from
/// before agents kept a key gets one here; an agent made since has had one
/// from the moment it was made ([`crate::onboarding::add_agent`]).
pub(crate) async fn learn_agent_keys(accounts: &Accounts, st: &mut State) -> bool {
    let mut changed = false;
    let instances: Vec<(InstanceKey, u32)> = st
        .registry
        .instances
        .iter()
        .map(|i| (i.key(), i.account))
        .collect();
    for (inst, account) in instances {
        let Some(ctx) = accounts.get_account(account) else {
            continue;
        };
        if let Some(k) = crate::rooms::own_key(&ctx).await {
            if st.registry.set_instance_key(&inst, &k) {
                println!("vilago: recorded {}'s key", inst.agent.0);
                changed = true;
            }
        }
    }
    changed
}
