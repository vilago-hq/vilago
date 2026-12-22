use crate::accounts::account_snapshot;
use crate::accounts::AccountMap;
use crate::board::refresh_board;
use crate::dc::Accounts;
use crate::dc::ChatId;
use crate::dc::Config;
use crate::dc::Context;
use crate::dc::EventType;
use crate::prompt::FIRST_AGENT_PERSONA;
use crate::reading::first_line;
use crate::rooms::humans_among;
use crate::rooms::members_of_chat;
use crate::rooms::person_is_here;
use crate::rooms::reach_conv;
use crate::rooms::seat_of;
use crate::rooms::InRoom;
use crate::state::devrig;
use crate::state::instance_dir;
use crate::state::load_state;
use crate::state::name_agents;
use crate::state::no_longer_waiting;
use crate::state::render_qr;
use crate::state::save_state;
use crate::state::state_path;
use crate::state::waiting;
use crate::state::Room;
use crate::state::State;
use crate::turn::take_turn_bounded;
use crate::turn_spawned::turn_seed;
use crate::turn_types::Phase;
use crate::turn_types::Turn;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::Actor;
use vilago_core::ConvId;
use vilago_core::EventKind;
use vilago_core::InstanceKey;
use vilago_core::Rung;
use vilago_core::Timeline;
use vilago_tools::Requester;

/// Mint `n` agent accounts, adopting any already in the accounts directory.
///
/// **Reuse is by position**, which is what `pitch` has always done: a re-run
/// adopts the accounts it finds rather than minting beside them. An account is
/// minted UNNAMED — a serial is its owner's initial and a number, and the
/// owner is not known until pairing — and `configure`d with an empty display
/// name; `name_agents` sets the real one once there is a person.
///
/// Returns the ids and how many were newly provisioned, for the count callers
/// print. A new account is made on `home`'s chatmail relay
/// ([`chatmail`]).
pub(crate) async fn mint_agents(
    home: &Path,
    accounts: &mut Accounts,
    n: usize,
    spoken_for: &[u32],
) -> Result<(Vec<u32>, usize)> {
    let free = adoptable(&accounts.get_all(), spoken_for);
    let mut minted = Vec::with_capacity(n);
    let mut provisioned = 0usize;
    for i in 0..n {
        let id = match free.get(i) {
            Some(id) => *id,
            None => {
                let id = accounts.add_account().await?;
                configure(home, &accounts.get_account(id).unwrap(), "").await?;
                provisioned += 1;
                id
            }
        };
        minted.push(id);
    }
    Ok((minted, provisioned))
}

/// Which accounts in the directory are free to hand to somebody.
///
/// **An account somebody already has is not spare.** Reuse by position is what
/// makes `pitch` re-runnable, and on a one-person install every account in the
/// directory belongs to that run, so the whole list is adoptable and this is
/// the identity function. It stops being the identity function the moment a
/// second person is admitted: `admit` asks for one account on an install whose
/// directory already holds the operator's, and position 0 is the operator's
/// first agent. Handing that back would put it in `pending_accounts` and give
/// it to whoever scans the invite -- the operator's own agent, reassigned, with
/// its timeline and its memory.
pub(crate) fn adoptable(existing: &[u32], spoken_for: &[u32]) -> Vec<u32> {
    existing
        .iter()
        .copied()
        .filter(|id| !spoken_for.contains(id))
        .collect()
}

/// Every account some person already has, by any route.
///
/// Registered instances AND the pending list: an account minted for somebody
/// who has not scanned yet is as spoken for as one they are using.
pub(crate) fn spoken_for(home: &Path, st: &State) -> Vec<u32> {
    let mut out: Vec<u32> = st.registry.instances.iter().map(|i| i.account).collect();
    out.extend(waiting(home, &st.registry).pending_accounts);
    out.sort();
    out.dedup();
    out
}
/// **An event of an account still pending** (#1600): a scan that finishes
/// on one is its owner arriving -- an invite's person made from it, or the
/// owner registered from the pending list -- and anything else on it
/// changes nothing. `accts` is the loop's snapshot, taken again when
/// somebody joins.
///
/// **The body of `serve::run_inner`'s block for it, as it was**, which calls
/// this where the block was and goes on to its next event: its `continue`s
/// are `return`s here, and the snapshot is assigned through `accts`.
/// `needless_borrow` is allowed so that the body reads as it did in the
/// loop, where `accounts` and `st` were owned.
#[allow(clippy::needless_borrow)]
pub(crate) async fn on_pending_event(
    home: &Path,
    accounts: &Accounts,
    accts: &mut AccountMap,
    mut st: &mut std::sync::Arc<State>,
    ev: &crate::dc::Event,
) {
    // **An invite's account is that invite's** (#686): the person
    // is made from it, or nobody is admitted.
    let invited = match vilago_core::Invites::open(home).and_then(|s| s.for_account(ev.id)) {
        Ok(m) => m,
        Err(e) => {
            // Not read, so not the first-run path either: that
            // would hand whoever this is every pending account.
            eprintln!("vilago: could not read the invites: {e:#}");
            return;
        }
    };
    if let Some(made) = invited {
        match joined_from(&accounts, ev.id, &ev.typ).await {
            Ok(Some(human)) => {
                let handshake = crate::inviting::on_handshake(
                    home,
                    &accounts,
                    std::sync::Arc::make_mut(&mut st),
                    &made,
                    &human,
                )
                .await;
                match handshake {
                    Ok(crate::inviting::Handshake::Joined(key)) => {
                        *accts = account_snapshot(&accounts);
                        // **Welcomed under the name they joined as**
                        // (#966): their own, or the invite's.
                        let registered = st
                            .registry
                            .humans
                            .iter()
                            .find(|h| h.id == key.human)
                            .map(|h| h.display.clone())
                            .unwrap_or_else(|| made.name.clone());
                        println!(
                            "vilago: {} <{}> has joined as {registered}; {key} is theirs",
                            human.display, human.address
                        );
                        let as_invited = Joined {
                            display: registered,
                            ..human
                        };
                        if let Err(e) = welcome_owner(home, &accounts, &st, &as_invited, &key).await
                        {
                            eprintln!("vilago: could not welcome them: {e:#}");
                        }
                    }
                    Ok(crate::inviting::Handshake::Turned) => println!(
                        "vilago: a handshake on {}'s invite admitted nobody",
                        made.name
                    ),
                    Err(e) => eprintln!(
                        "vilago: could not take the handshake on {}'s invite: {e:#}",
                        made.name
                    ),
                }
            }
            Ok(None) => {}
            Err(e) => eprintln!("vilago: could not read the handshake: {e:#}"),
        }
        return;
    }
    match joined_from(&accounts, ev.id, &ev.typ).await {
        Ok(Some(human)) => {
            // **An admitted person takes THEIR account, not the whole
            // pending list** -- `scan_claims` is the rule.
            let w = waiting(home, &st.registry);
            let (pending, admitted) = scan_claims(&w.pending_accounts, &w.admitted_for, ev.id);
            match register_owner(
                home,
                &accounts,
                std::sync::Arc::make_mut(&mut st),
                &pending,
                &human,
            )
            .await
            {
                Ok(key) => {
                    *accts = account_snapshot(&accounts);
                    println!(
                        "vilago: {} <{}> {}; {key} is theirs",
                        human.display,
                        human.address,
                        match &admitted {
                            Some(_) => "has joined",
                            None => "is the operator",
                        }
                    );
                    if let Err(e) = welcome_owner(home, &accounts, &st, &human, &key).await {
                        eprintln!("vilago: could not welcome them: {e:#}");
                    }
                }
                Err(e) => {
                    // Nothing was taken off the pending list: that is
                    // done only once the registration is written, so a
                    // retry finds the accounts, and the name this one
                    // was admitted under, as they were (#678).
                    eprintln!("vilago: could not register them: {e:#}");
                }
            }
        }
        Ok(None) => {}
        Err(e) => eprintln!("vilago: could not read the handshake: {e:#}"),
    }
}

/// Register the owner a completed securejoin produced, and name the pending
/// agents after them.
///
/// **One implementation, two callers.** `pitch` registers an owner the same way
/// `run` does when a scan arrives; the registry allocation, the serial naming
/// and the account display names are one path, so a change to the naming rule
/// cannot reach only one of them.
///
/// The vCard that arrived with the handshake is the first time an install knows
/// whose agents these are. The REGISTRY allocates the prefix — `add_person`
/// assigns it against every prefix and id already taken, which is what makes
/// Alice `a` and Andrej `ak`, and it is their id too (#983) — and
/// `name_agents` turns it into serials.
pub(crate) async fn register_owner(
    home: &Path,
    accounts: &Accounts,
    st: &mut State,
    pending: &[u32],
    human: &Joined,
) -> Result<InstanceKey> {
    // **The loop's state changes only once it is saved** (#1536, D1): on a
    // copy, written, then put in its place. Changed first, a save that failed
    // left the person registered in this process alone -- told nothing,
    // retried never, and gone at the next start.
    let mine = st;
    let st = &mut mine.clone();
    // **Who they are is their key** (#983): somebody already here who scans
    // again is them, and anybody else is a new person whose id is their
    // prefix -- never made from their name, which could fold a newcomer
    // called Yuki into Yuki.
    let known = human
        .key
        .as_deref()
        .and_then(|k| st.registry.human_by_key(Some(k)))
        .map(|p| p.id.clone());
    let h = match known {
        Some(id) => st.registry.add_human(&id.0, &human.display, &human.address),
        None => st.registry.add_person(&human.display, &human.address),
    };
    // **Their key, recorded at pairing** (#655): until this, the first binding
    // was the next boot's `learn_keys`, and they were matched by address
    // until then. A person who already has another key keeps it; a new one
    // is the operator's to bind.
    if let Some(k) = &human.key {
        st.registry.note_key(&h, k, &human.address);
        if st.registry.human_by_key(Some(k)).map(|p| &p.id) != Some(&h) {
            eprintln!(
                "vilago: {} paired with a key that is not the one recorded for them, so \
                 it was not taken. `vilago bind-key {} {k}` binds it.",
                h.0, h.0
            );
        }
    }
    let agent_ids = name_agents(accounts, pending, &st.registry.prefix_of(&h)).await?;
    let mut first = None;
    for (id, name) in &agent_ids {
        let ctx = accounts.get_account(*id).context("agent account")?;
        add_agent(
            &mut st.registry,
            &h,
            name,
            *id,
            &ctx,
            vilago_core::AgentKind::Agent,
        )
        .await?;
        if first.is_none() {
            first = Some(InstanceKey::new(&h.0, name));
        }
    }
    let first = first.context("no pending account to register")?;
    save_state(home, st)?;
    *mine = std::mem::take(st);
    // The second of two writes, after the registration is on disk: a failure
    // leaves the accounts listed as well as registered, which `waiting` reads
    // as not pending (#678).
    if let Err(e) = no_longer_waiting(home, pending) {
        eprintln!(
            "vilago: {} is registered, but their accounts could not be taken off the \
             pending list: {e:#}",
            h.0
        );
    }
    Ok(first)
}

/// **Is this agent's own person in this conversation?** — ADR 0001 §5, #123.
///
/// `None` means it could not be established, which callers must treat as "no"
/// rather than "yes": `member_of` above takes the same reading of an error, and
/// for the same reason -- a rule about who may learn what should read an
/// unknown narrowly.
///
/// **Resolved by key only** (#655), through `Registry::human_by_key`. Matching
/// on the address would make another key carrying the person's address into
/// them; matching on nothing would make a person whose address dc-core
/// rewrote into a stranger, and here a stranger is somebody their own agent
/// stops hearing.
///
/// **Asked of dc-core with one person on the install too** (#655, Yuki
/// 2026-10-01). It used to be `true` without asking when there was nobody
/// else registered, on the reasoning that every room then holds the only
/// person there is. A stranger's one-to-one does not, and neither does a
/// one-to-one from another key under the person's address. The cost is
/// `get_chat_contacts` plus a contact lookup per member, per message per
/// account, which every install with two people already paid.
pub(crate) async fn its_human_is_here(
    ctx: &Context,
    chat_id: ChatId,
    registry: &vilago_core::Humans,
    human: &vilago_core::HumanId,
) -> Option<bool> {
    // Through the same reading and the same projection the ring uses. It had
    // its own copy of this walk, and the two sites then disagreed in the way
    // that matters: an agent refused here still took a turn, because the ring
    // was reading a list this function never touched.
    let members = members_of_chat(ctx, chat_id).await?;
    Some(person_is_here(&humans_among(&members, registry), human))
}

/// **What a completed securejoin on a pending account claims** — #120.
///
/// Returns the accounts to register to whoever just scanned, and the name they
/// were admitted under if they were admitted rather than arriving first.
///
/// Two cases, and the difference is the whole of admission:
///
/// - **Nobody claimed this account**: it is the install's own, from `pitch` or
///   `setup`, and the person scanning is the operator arriving. They take every
///   pending account at once — which is why `pitch` mints two and both are
///   theirs.
/// - **Somebody did**: exactly one account, for exactly the person named. The
///   rest of the pending list is not theirs and must survive.
///
/// Pure, so the rule can be tested. It was inline in the run loop, where the
/// only way to exercise it was a live securejoin.
pub(crate) fn scan_claims(
    pending: &[u32],
    admitted_for: &std::collections::BTreeMap<u32, String>,
    account: u32,
) -> (Vec<u32>, Option<String>) {
    match admitted_for.get(&account) {
        Some(name) => (vec![account], Some(name.clone())),
        // **Everything pending that is nobody else's.** Filtering here rather
        // than taking the list whole is what stops the first-run branch
        // swallowing an account somebody was admitted for: it reads whether
        // each account is spoken for, not only whether the SCANNING one is.
        //
        // Raised in review of #152 as unreachable today, and it is -- `admit`
        // refuses until an operator exists, and registering the operator drains
        // their own pending accounts, so the two never coexist in the
        // documented flow. That is an argument from a sequence nothing
        // enforces, which is the kind this codebase pays for later. The filter
        // costs a line and removes the dependency.
        None => (
            pending
                .iter()
                .copied()
                .filter(|a| !admitted_for.contains_key(a))
                .collect(),
            None,
        ),
    }
}

// ---------------------------------------------------------------- admit

/// **Admit a second person with no phone in the room** — the `--dev` half of
/// [`admit`], and the same trade `pitch --dev` makes.
///
/// CONTEXT.md's *dev human* is "the simulated person `vilago pitch --dev`
/// provisions... exists so automated tests need no phone". Everything
/// multi-human is vacuous with one person, so without this the rules that
/// matter most — an agent refused a room its person is not in, a ring offering
/// to both rosters — can only be tested by reasoning about them.
///
/// **No securejoin, and that is what makes it usable from a test.** Like
/// `pitch --dev`, the person and their agent become key-contacts by exchanging
/// vCards, which carry the public key and need no handshake. The real path's
/// scan is what this stands in for; the registry ends up in the same shape
/// either way, which is the property a rig needs.
///
/// **It is not a second implementation of admission.** The prefix allocation,
/// the registry write and the instance naming are the same calls the real path
/// makes. What it skips is minting an invite and waiting for somebody to scan
/// it.
pub(crate) async fn admit_dev(home: &Path, display: &str) -> Result<()> {
    let mut st = load_state(home)?;
    if st.registry.humans.is_empty() {
        bail!("nobody runs this install yet; `vilago pitch --dev` first");
    }
    if st
        .registry
        .humans
        .iter()
        .any(|h| h.display.eq_ignore_ascii_case(display))
    {
        bail!("{display} is already on this install");
    }

    let mut accounts = Accounts::new(home.join("accounts"), true).await?;
    let mut hacc = Accounts::new(home.join("devhuman"), true).await?;

    let (minted, provisioned) = mint_agents(home, &mut accounts, 1, &spoken_for(home, &st)).await?;

    // Their own stand-in account, beside the first person's in the same
    // directory -- see `State::dev_human_accounts`.
    let human_account = hacc.add_account().await?;
    let human_ctx = hacc
        .get_account(human_account)
        .context("the account just added")?;
    configure(home, &human_ctx, display).await?;
    let human_addr = addr(&human_ctx).await?;

    // Through the registry, which allocates the prefix against everybody
    // else's -- so `s1` rather than a second `j1`.
    let h = st.registry.add_person(display, &human_addr);
    // Their key, as pairing records it (#655).
    if let Some(k) = crate::rooms::own_key(&human_ctx).await {
        st.registry.note_key(&h, &k, &human_addr);
    }
    let agent_ids = name_agents(&accounts, &minted, &st.registry.prefix_of(&h)).await?;

    accounts.start_io().await;
    hacc.start_io().await;

    // Key-contacts by vCard, exactly as `pitch --dev` does it and for the same
    // reason: there is no shared chat yet, so there is nothing to handshake
    // over.
    for (aid, name) in &agent_ids {
        let agent = accounts.get_account(*aid).context("agent account")?;
        crate::dc::exchange_cards(&human_ctx, &agent).await?;
        add_agent(
            &mut st.registry,
            &h,
            name,
            *aid,
            &agent,
            vilago_core::AgentKind::Agent,
        )
        .await?;
    }

    // **Everybody already here, both ways round.** An encrypted group admits
    // only key-contacts -- dc-core refuses an address-contact with "Only
    // key-contacts can be added to encrypted chats" -- and the person who
    // opens a room is the one who needs all of its members. So the new person
    // must hold every existing agent's key as well as every existing person's,
    // or `vilago room --as sam --with r1` cannot build the one room that makes
    // ADR 0001 §5 testable: an agent in a room its own person is not in.
    //
    // A vCard carries the public key, so none of this needs a handshake. That
    // is the whole trade `pitch --dev` makes and the reason a simulated person
    // exists at all.
    //
    // Being a key-contact is not authority. Who may speak where is the room's
    // membership and the registry, neither of which this touches.
    let prior_humans: Vec<u32> = devrig(home)
        .load()
        .dev_human_accounts
        .values()
        .copied()
        .collect();
    let prior_agents: Vec<u32> = st
        .registry
        .instances
        .iter()
        .filter(|i| i.human != h)
        .map(|i| i.account)
        .collect();

    for other in &prior_humans {
        let Some(o) = hacc.get_account(*other) else {
            continue;
        };
        crate::dc::exchange_cards(&human_ctx, &o).await?;
        // And that person holds the new agents' keys, so they can open a room
        // with one -- the mirror of the room this exists for.
        for (aid, _) in &agent_ids {
            let agent = accounts.get_account(*aid).context("agent account")?;
            crate::dc::exchange_cards(&o, &agent).await?;
        }
    }

    for other in &prior_agents {
        let Some(o) = accounts.get_account(*other) else {
            continue;
        };
        crate::dc::exchange_cards(&human_ctx, &o).await?;
    }

    save_state(home, &st)?;
    devrig(home).update(|r| {
        r.dev_human_accounts.insert(h.0.clone(), human_account);
    })?;
    accounts.stop_io().await;
    hacc.stop_io().await;

    // +1: their own stand-in account is always newly provisioned, because a
    // person who is already here is refused above.
    println!(
        "chatmail accounts: {} newly provisioned, {} reused",
        provisioned + 1,
        minted.len() - provisioned
    );
    println!(
        "admitted {display} <{human_addr}> as {}, with {}",
        h.0,
        agent_ids
            .iter()
            .map(|(_, n)| n.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!("no invite and no scan: this is the simulated person, for the rig.");
    Ok(())
}

/// **`vilago bind-key <person> <fingerprint>`** (#655, Yuki 2026-10-01): the
/// operator binds a new key to a person -- Delta Chat reinstalled without a
/// backup, or a new device that made its own key. Until this runs, a key
/// nobody has is a stranger to every agent, whatever address it carries.
/// Nothing that arrives by mail adds a key.
///
/// **Only while `vilago run` is not up.** The service writes `state.json`
/// from what it holds in memory, which would undo this edit. Holding the
/// accounts directory is the check: dc-core lets one process hold it, and
/// refuses a second with "Delta Chat is already running".
pub(crate) async fn bind_key(home: &Path, person: &str, fingerprint: &str) -> Result<()> {
    let _held = Accounts::new(home.join("accounts"), true).await.context(
        "the accounts directory is in use, so `vilago run` is probably up: stop it, \
         bind the key, and start it again",
    )?;
    let mut st = load_state(home)?;
    let who = vilago_core::HumanId(person.trim().to_string());
    if st.registry.bind_key(&who, fingerprint)? {
        save_state(home, &st)?;
        println!(
            "bound that key to {}: their agents know them by it from the next start",
            who.0
        );
    } else {
        println!("{} already has that key", who.0);
    }
    Ok(())
}

/// **Invite a person from the host** (#120, #686): the command-line way to
/// what an operator otherwise asks one of their agents for.
///
/// The agent is Ariel until the person joins under their own Delta Chat
/// name and the agent gets its serial (#966). This uses the same store,
/// provider (the operator's first agent's), 24 hours and handshake as
/// `inviting`. The command is the operator's yes, so it is
/// recorded as asked and answered at once, and the link is printed here
/// rather than posted. Refused while `vilago run` is up, which holds the
/// accounts directory; ask an agent then.
///
/// **It does not wait for the scan**, for the reason first-run §5 gives: the
/// harness takes the handshake whenever it arrives, this boot or a later
/// one, and ends the invite after 24 hours.
///
/// **It puts nobody in a room.** It creates a person and their first agent.
/// Which rooms either joins is separate, because ADR 0001 §2 puts the consent
/// moment at the room.
pub(crate) async fn admit(home: &Path, display: &str) -> Result<()> {
    let display = display.trim();
    vilago_core::invites::check_name(display)
        .map_err(|e| anyhow::anyhow!("{e} Usage: vilago admit \"Sam\""))?;
    let mut accounts = Accounts::new(home.join("accounts"), true).await.context(
        "the accounts directory is in use, so `vilago run` is probably up: ask one of your \
         agents to invite them instead, in your one-to-one with it",
    )?;
    let mut st = load_state(home)?;
    let operator = st.registry.operator().cloned().context(
        "nobody runs this install yet. `vilago setup` first -- the person who does the \
         inviting has to exist before they can invite anybody.",
    )?;
    let first = st
        .registry
        .first_agent_of(&operator)
        .with_context(|| format!("{} has no agent", operator.0))?
        .clone();
    let conv = seat_of(&st.registry, &first.key())
        .with_context(|| format!("{} has no one-to-one with {}", first.key(), operator.0))?;
    let store = vilago_core::Invites::open(home)?;
    if store.reserved()?.names.contains(&display.to_lowercase()) {
        bail!("an invite for {display} is already open, or waiting for an answer");
    }
    let p = store.request_now(&operator, &first.agent, &conv, display)?;
    let (account, plan) = match crate::inviting::make_invite(
        home,
        &mut accounts,
        &mut st,
        &store,
        &p,
        &crate::inviting::Network,
    )
    .await
    {
        Ok(m) => m,
        Err(e) => {
            store.record_failed(p.request, &format!("{e:#}"))?;
            return Err(e);
        }
    };
    accounts.start_io().await;
    let ctx = accounts
        .get_account(account)
        .context("the account just made")?;
    let qr = crate::dc::securejoin_qr(&ctx, None)
        .await
        .context("mint the link");
    accounts.stop_io().await;
    let qr = match qr {
        Ok(q) => q,
        Err(e) => {
            // Made, and nobody can be given it: ended at the next start.
            if let Err(why) = store.ask_cancel(display)? {
                eprintln!("vilago: and could not cancel it: {why}");
            }
            return Err(e);
        }
    };
    let first = crate::inviting::unnamed();
    println!(
        "\ninviting {display}. Their first agent runs on {}. It is called {first} until they \
         join, then takes its name and number from their own Delta Chat name ({display}, if \
         it gives none they can go by).",
        plan.runs_on.provider
    );
    println!("\n{}", render_qr(&qr));
    println!("send them this, to open in Delta Chat:\n\n{qr}\n");
    println!(
        "It admits the first person who opens it, once, within 24 hours of now; after\n\
         that `vilago run` removes it. Nothing happens until they open it, and\n\
         `vilago run` is what takes them in. They are not in any room yet -- add their\n\
         agent to one when you want it there.\n\n\
         Removing them later stops their agents taking turns. It does not reach what\n\
         those agents already wrote into a room's folder, or what other agents learned\n\
         from them."
    );
    Ok(())
}

// ---------------------------------------------------------------- pitch

pub(crate) async fn pitch(home: &Path, dev: bool) -> Result<()> {
    if state_path(home).exists() {
        println!("already pitched; state at {}", state_path(home).display());
        return Ok(());
    }
    let mut accounts = Accounts::new(home.join("accounts"), true).await?;
    // The dev human stands in for a person with their own Delta Chat client, so
    // it gets its OWN accounts directory. dc-core allows one process per
    // accounts dir (accounts.lock), so sharing one would stop `vilago say` from
    // running while `vilago run` holds it -- and would model the wrong thing.
    let mut hacc = Accounts::new(home.join("devhuman"), true).await?;

    let mut provisioned = 0usize;

    // TWO agents from the start: a room with a single voice cannot exercise
    // turn-taking, addressing or exactly-once at all. Neither is special --
    // ADR 0002 §1 as revised puts the attention budget in the harness, so the
    // job that once justified a chief of staff is not an agent's any more.
    //
    // **UNNAMED HERE, because their names are not ours to choose.** A serial is
    // its owner's initial and a number, so it cannot be known before the owner
    // is -- and `vilago pitch` learns who that is at pairing, from the vCard
    // dc-core builds when they scan the invite. This block mints the chatmail
    // accounts and nothing else; `name_agents` sets the display names once
    // there is a person to derive them from.
    const AGENTS_AT_PITCH: usize = 2;
    let (accounts_minted, minted_now) =
        mint_agents(home, &mut accounts, AGENTS_AT_PITCH, &[]).await?;
    provisioned += minted_now;

    if !dev {
        // The real path: a person with Delta Chat on their own device scans the
        // first agent's invite. No simulated human, no second accounts directory.
        println!(
            "chatmail accounts: {provisioned} newly provisioned, {} reused",
            accounts_minted.len() - provisioned
        );
        accounts.start_io().await;
        let first_account = accounts_minted[0];
        let first = accounts.get_account(first_account).context("first agent")?;

        let human = await_owner(&accounts, &first, first_account).await?;
        let mut st = State::default();
        register_owner(home, &accounts, &mut st, &accounts_minted, &human).await?;

        println!("\nowner is {} <{}>", human.display, human.address);
        println!(
            "your first agent is {} — say hello to it in Delta Chat.",
            addr(&first).await?
        );
        println!("then run `vilago run`.");
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        accounts.stop_io().await;
        return Ok(());
    }

    // The simulated human stands in for a person, so it has a name like one.
    // VILAGO_DEV_HUMAN sets it, because the whole point of deriving a serial
    // from the owner is that a test can change the owner and watch the serials
    // follow.
    let dev_human = std::env::var("VILAGO_DEV_HUMAN").unwrap_or_else(|_| "Dev Human".into());
    let human_id = match hacc.get_all().first() {
        Some(id) => *id,
        None => {
            let id = hacc.add_account().await?;
            configure(home, &hacc.get_account(id).unwrap(), &dev_human).await?;
            provisioned += 1;
            id
        }
    };
    let human = hacc.get_account(human_id).context("human account")?;
    // Derived from the stand-in exactly as the real path derives from a vCard,
    // and through the registry for the same reason.
    let mut registry = vilago_core::Humans::default();
    let human_addr = addr(&human).await?;
    let h = registry.add_person(&dev_human, &human_addr);
    // Their key, as pairing records it (#655).
    if let Some(k) = crate::rooms::own_key(&human).await {
        registry.note_key(&h, &k, &human_addr);
    }
    let agent_ids = name_agents(&accounts, &accounts_minted, &registry.prefix_of(&h)).await?;
    println!(
        "chatmail accounts: {provisioned} newly provisioned, {} reused",
        agent_ids.len() + 1 - provisioned
    );

    accounts.start_io().await;
    hacc.start_io().await;

    // Every group member must be a key-contact. A vCard carries the public key,
    // so this needs no handshake and nothing to scan — the only path available
    // when there is no shared chat yet.
    let mut on_human = Vec::new();
    for (id, _) in &agent_ids {
        let agent = accounts.get_account(*id).context("agent account")?;
        let (agent_on_human, _) = crate::dc::exchange_cards(&human, &agent).await?;
        let agent_on_human = agent_on_human.context("import agent vcard")?;
        on_human.push(agent_on_human);
    }

    // **Saved before the room is made** (#971): every add to a group reads
    // who is known from state.json, and refuses while anybody isn't.
    for (id, name) in &agent_ids {
        let agent = accounts.get_account(*id).context("agent account")?;
        add_agent(
            &mut registry,
            &h,
            name,
            *id,
            &agent,
            vilago_core::AgentKind::Agent,
        )
        .await?;
    }

    let operator = h.0.clone();
    let st = State {
        registry,
        ..Default::default()
    };
    save_state(home, &st)?;

    // The HUMAN creates the room and invites the agents — the product's shape:
    // you add an agent to a conversation the way you add a person.
    let room = crate::dc::create_group(&human, "Vilago").await?;
    for c in &on_human {
        crate::dc::add_to_chat(&human, room, *c).await?;
    }
    let grpid = crate::dc::chat(&human, room).await?.grpid.clone();
    if grpid.is_empty() {
        bail!("group has no grpid, so dc-core does not consider it encrypted");
    }
    // A fresh pitch: the rig is exactly this one person and this one room,
    // whatever an earlier pitch of this home left.
    devrig(home).update(|r| {
        r.dev_human_account = human_id;
        r.dev_human_accounts = std::collections::BTreeMap::from([(operator, human_id)]);
        r.rooms = vec![Room {
            name: "main".into(),
            grpid: grpid.clone(),
        }];
    })?;

    for (id, name) in &agent_ids {
        let agent = accounts.get_account(*id).context("agent account")?;
        println!("{:<6} = {}", name, addr(&agent).await?);
    }
    println!("human  = {}", addr(&human).await?);
    println!("room   = {grpid}");
    println!("\npitched. now run `vilago run`, and in another shell `vilago say hello`.");
    // Let the group-creation message flush before dropping the transports.
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    accounts.stop_io().await;
    hacc.stop_io().await;
    Ok(())
}

/// Accepts contact-request chats that contain this instance's own human.
///
/// **An agent added to a group by another agent gets the chat `Blocked::Request`
/// — a contact request — and dc-core emits no `IncomingMsg` for it.** So the
/// accept cannot live inside the message handler: the handler never runs. That
/// is a chicken-and-egg the harness has to break from outside, at startup and
/// whenever the chat list changes.
///
/// The rule is deliberately narrow rather than "accept everything". Harness
/// accounts are non-bots on purpose — a bot account auto-accepts every contact
/// request and bypasses the admission gate entirely — so the predicate is
/// **the instance's own human is a member**, which is also exactly D1: a human
/// is in the room.
pub(crate) async fn accept_owned_requests(
    ctx: &Context,
    inst: &vilago_core::Instance,
    registry: &vilago_core::Humans,
) -> Result<usize> {
    let list = crate::dc::Chatlist::try_load(ctx, 0, None, None).await?;
    let mut accepted = 0;
    for i in 0..list.len() {
        if accept_if_owned(ctx, inst, registry, list.get_chat_id(i)?).await? {
            accepted += 1;
        }
    }
    Ok(accepted)
}

/// **One chat of [`accept_owned_requests`]**: accept it if it is a contact
/// request with this instance's own human in it. `Ok(true)` when it was
/// accepted.
///
/// On its own because an event that names the chat it changed needs only
/// that chat looked at (#360): every message the harness sends emits one, and
/// scanning the whole chat list for each was a per-message cost.
pub(crate) async fn accept_if_owned(
    ctx: &Context,
    inst: &vilago_core::Instance,
    registry: &vilago_core::Humans,
    id: ChatId,
) -> Result<bool> {
    let Some(human) = registry.humans.iter().find(|h| h.id == inst.human) else {
        return Ok(false);
    };
    {
        let chat = crate::dc::chat(ctx, id).await?;
        if !chat.is_contact_request() {
            return Ok(false);
        }
        // **By key** (#655): a member carrying one of the person's addresses
        // under another key is not them, and accepting its chat would count
        // it as a one-to-one dc-core then prefers when looking up by address.
        let members = crate::dc::members(ctx, id).await.unwrap_or_default();
        let mut has_owner = false;
        for c in members {
            if let Ok(contact) = crate::dc::Contact::get_by_id(ctx, c).await {
                let fp = contact.fingerprint().map(|f| f.hex());
                if registry
                    .human_by_key(fp.as_deref())
                    .is_some_and(|h| h.id == human.id)
                {
                    has_owner = true;
                    break;
                }
            }
        }
        if has_owner {
            id.accept(ctx).await?;
            println!(
                "vilago: {} accepted {:?} (its human is in it)",
                inst.key(),
                chat.get_name()
            );
            return Ok(true);
        }
    }
    Ok(false)
}

/// Which chats an event asks to be checked for contact requests (#360).
#[derive(Debug, PartialEq)]
pub(crate) enum Recheck {
    /// The event is not about the chat list.
    Nothing,
    /// It named the one chat it changed.
    One(ChatId),
    /// It changed several, and says 0: every chat is looked at.
    All,
}

/// **A contact request has to be accepted before an agent can answer in it.**
/// The first message in a chat dc-core has just created -- a group or a
/// one-to-one -- comes as `IncomingMsg`, and `on_message` accepts it; a new
/// group also emits `ChatModified(new_chat_id)`. Later messages in a chat still
/// awaiting acceptance come as `MsgsChanged { chat_id }`, not `IncomingMsg`,
/// and only these rechecks see them (deploy, reading dc-core 322dd11's
/// `receive_imf`, on PR #377).
///
/// Both events name the chat they changed; `MsgsChanged` says 0 when it
/// changed several (dc-core's own doc on the field). A special id (trash, the
/// archive link) is never a contact request.
pub(crate) fn recheck_for(ev: &EventType) -> Recheck {
    let id = match ev {
        EventType::ChatModified(id) => *id,
        EventType::MsgsChanged { chat_id, .. } => *chat_id,
        _ => return Recheck::Nothing,
    };
    if id.is_unset() {
        Recheck::All
    } else if id.is_special() {
        Recheck::Nothing
    } else {
        Recheck::One(id)
    }
}

/// Opens a group containing the owner and every one of their agents.
///
/// The person's longest-standing agent creates it, which is the only option
/// from a CLI — the harness can act as an agent and not as a person. It is an
/// ordinary participant doing an ordinary thing, not a role: see
/// `Humans::first_agent_of`. D1 still holds — the group contains a human.
pub(crate) async fn group(home: &Path, name: &str) -> Result<()> {
    let name = name.trim();
    if name.is_empty() {
        bail!("usage: vilago group NAME");
    }
    let st = crate::state::current(home)?;
    if devrig(home).load().rooms.iter().any(|r| r.name == name) {
        bail!("a room named {name:?} already exists");
    }
    let human = st
        .registry
        .humans
        .first()
        .context("no humans — run `vilago pitch`")?
        .clone();
    let creator = st
        .registry
        .first_agent_of(&human.id)
        .context("this human has no agents")?
        .clone();
    let others: Vec<_> = st
        .registry
        .instances_of(&human.id)
        .into_iter()
        .filter(|i| i.account != creator.account)
        .cloned()
        .collect();

    let mut accounts = Accounts::new(home.join("accounts"), true).await?;
    let creator_ctx = accounts
        .get_account(creator.account)
        .context("pa account")?;
    accounts.start_io().await;

    // The creating agent must hold every member as a KEY-contact to add them.
    // The owner arrived by securejoin; the other agents did not, so exchange
    // vCards — which carry the public key, so no handshake is needed.
    let mut members = Vec::new();
    // **By their key** (#655, D4).
    members.push(
        crate::rooms::person_contact(&creator_ctx, &st.registry, &human.id)
            .await
            .with_context(|| {
                format!(
                    "that agent holds no contact with {}'s key -- securejoin first",
                    human.id.0
                )
            })?,
    );

    for inst in &others {
        let ctx = accounts
            .get_account(inst.account)
            .context("agent account")?;
        // Both ways: the creator adds the agent, and the agent can reach the
        // creator directly later.
        let (on_creator, _) = crate::dc::exchange_cards(&creator_ctx, &ctx).await?;
        let on_creator = on_creator.context("import agent vcard onto the room creator")?;
        members.push(on_creator);
    }

    let room = crate::dc::create_group(&creator_ctx, name).await?;
    for m in &members {
        crate::dc::add_to_chat(&creator_ctx, room, *m).await?;
    }
    let grpid = crate::dc::chat(&creator_ctx, room).await?.grpid.clone();
    if grpid.is_empty() {
        bail!("group has no grpid, so dc-core does not consider it encrypted");
    }

    // A group is invisible to its members until something is said in it.
    crate::dc::send_text(
        &creator_ctx,
        room,
        format!(
            "{name} is open. {} here. Mention an agent by name to address it — \
         anything unaddressed comes to me.",
            creator.agent.0
        ),
    )
    .await?;

    devrig(home).update(|r| {
        r.rooms.push(Room {
            name: name.into(),
            grpid: grpid.clone(),
        })
    })?;
    println!("group {name:?} = {grpid}");
    println!(
        "members: {} + {}",
        human.display,
        others
            .iter()
            .map(|i| i.agent.0.clone())
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!("(0 new chatmail accounts)");
    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
    accounts.stop_io().await;
    Ok(())
}

/// A person who has completed securejoin with one of their agents.
pub(crate) struct Joined {
    pub(crate) display: String,
    pub(crate) address: String,
    /// **Their key**, from the contact the securejoin verified (#655): what
    /// every check of who they are reads. `None` only for a contact dc-core
    /// holds no key for, which a completed securejoin does not leave.
    pub(crate) key: Option<String>,
}

/// How long to hold the invite open. n-way's equivalent blocks **forever**
/// (`waitForPairing`), which its own notes record as the reason a headless
/// install reads as a hang rather than as a prompt (#712). A wait without a
/// ceiling only moves the failure; a ceiling whose expiry is silent moves it
/// again. So: bounded, and the expiry says what to do next.
pub(crate) fn pairing_ceiling() -> std::time::Duration {
    std::time::Duration::from_secs(
        std::env::var("VILAGO_PAIR_TIMEOUT_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(600),
    )
}

/// The owner, if this event is a finished handshake.
///
/// Progress 1000 is dc-core's "this handshake is finished". Anything less is a
/// step, not an arrival.
///
/// **One reader for both waiters.** `pitch` waits in `await_owner` and `run`
/// waits in its event loop; the contact, the display name and the key are
/// one path, so a handshake that registers an owner cannot mean two
/// different things depending on which command was watching.
pub(crate) async fn joined_from(
    accounts: &Accounts,
    account: u32,
    typ: &EventType,
) -> Result<Option<Joined>> {
    let EventType::SecurejoinInviterProgress {
        contact_id,
        progress,
        ..
    } = typ
    else {
        return Ok(None);
    };
    if *progress != 1000 {
        return Ok(None);
    }
    let ctx = accounts
        .get_account(account)
        .context("the account that paired")?;
    let c = crate::dc::Contact::get_by_id(&ctx, *contact_id).await?;
    let address = c.get_addr().to_string();
    let display = {
        let d = c.get_display_name().trim().to_string();
        if d.is_empty() {
            address.clone()
        } else {
            d
        }
    };
    Ok(Some(Joined {
        display,
        key: c.fingerprint().map(|f| f.hex()),
        address,
    }))
}

/// Mints an agent's contact invite and waits for the first person to scan it.
///
/// **First arrival wins.** The invite is the account's contact QR and admits
/// whoever opens it, so the person who completes securejoin is the owner and
/// everybody after is not.
pub(crate) async fn await_owner(
    accounts: &Accounts,
    first: &Context,
    first_account: u32,
) -> Result<Joined> {
    let emitter = accounts.get_event_emitter();
    let qr = crate::dc::securejoin_qr(first, None)
        .await
        .context("mint the invite")?;

    println!("\n{}", render_qr(&qr));
    println!("Scan this with Delta Chat, or open the link on the device running it:\n");
    println!("  {qr}\n");
    println!(
        "Waiting up to {}s for you to scan it… (first person to join becomes the owner)",
        pairing_ceiling().as_secs()
    );

    let deadline = std::time::Instant::now() + pairing_ceiling();
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            bail!(
                "nobody scanned the invite within {}s. Nothing was lost — run `vilago invite` to \
                 mint another, or `vilago pitch --dev` for a simulated human.",
                pairing_ceiling().as_secs()
            );
        }
        let Ok(Some(ev)) =
            tokio::time::timeout(left.min(std::time::Duration::from_secs(5)), emitter.recv()).await
        else {
            continue;
        };
        if ev.id != first_account {
            continue;
        }
        if let Some(joined) = joined_from(accounts, ev.id, &ev.typ).await? {
            return Ok(joined);
        }
    }
}

/// Print a pending account's invite and record it where a person can find it.
///
/// The URL goes to `$VILAGO_HOME/invite.txt` as well as the terminal: a
/// terminal scrolls away, and the file is what the person can still open when
/// they come back to it.
pub(crate) async fn announce_invite(
    home: &Path,
    accounts: &Accounts,
    account: u32,
) -> Result<String> {
    let ctx = accounts.get_account(account).context("pending account")?;
    let qr = crate::dc::securejoin_qr(&ctx, None)
        .await
        .context("mint the invite")?;
    let path = write_invite(home, &qr)?;
    println!("\n{}", render_qr(&qr));
    println!("Scan this with Delta Chat, or open the link on the device running it:\n");
    println!("  {qr}\n");
    println!("(the link is also in {})", path.display());
    Ok(qr)
}

/// The invite URL where a person can still find it after the terminal scrolls.
///
/// One writer for `setup` and `run`, so the file a headless install tells
/// people to open cannot be written by one and named differently by the other.
pub(crate) fn write_invite(home: &Path, qr: &str) -> Result<PathBuf> {
    let path = home.join("invite.txt");
    std::fs::write(&path, format!("{qr}\n"))
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

/// What the board says when its person arrives: the operator's rows, or an
/// invited person's (`operator` false).
///
/// **Only what is built** (D5): a row the install cannot close is a promise
/// the agent cannot keep. Inviting another human is still not here.
///
/// **An invited person starts elsewhere** (#1001, Yuki 2026-10-11): connect
/// email and calendar, learn about ideas, add another agent. The keys for
/// pictures and live calls are the operator's to add, so those rows stay the
/// operator's.
///
/// **Pictures and live calls are asked for in chat, with a card** (#423).
/// These rows used to send them to `config.toml`'s `[images]` and
/// `[realtime]`, which nobody in the chat can edit. MEASURED on base,
/// 2026-09-27: asked to add OpenAI for calls, j1 found the `[realtime]` row
/// and asked Yuki what to put in config.toml, twice, instead of sending the
/// card. Since #407 and #416 a key pasted into a card does both.
///
/// **Only what the install can't already do** (#504). The pictures row is left
/// out when an image client resolves from `config.toml`, and the live-calls row
/// when `[realtime]` does. MEASURED 2026-09-29 on a Spawn droplet whose only
/// provider was OpenRouter: its agent read "Ask me to add OpenRouter … and then
/// I can make pictures" on its own board and answered a request for a picture
/// by asking for OpenRouter. The config is read here, by the one function
/// `welcome_owner` calls, so the check cannot be skipped by a caller.
pub(crate) fn onboarding_rows(
    home: &Path,
    operator: bool,
) -> Vec<(vilago_core::Verb, vilago_core::Pointer, String)> {
    let row = |(verb, pointer, note): (vilago_core::Verb, &str, &str)| {
        (
            verb,
            vilago_core::Pointer::new(pointer).expect("a non-empty pointer"),
            note.to_string(),
        )
    };
    if !operator {
        return [
            (
                vilago_core::Verb::Do,
                "email and calendar",
                "Tap Set up to connect your Gmail and its calendar, or ask me. Then I \
                 can read and search them for you.",
            ),
            (
                vilago_core::Verb::Do,
                "ideas",
                "Tap See ideas for what Vilago is and what your agents can do for you.",
            ),
            (
                vilago_core::Verb::Do,
                "another agent",
                "Choose what it is for and what it runs on: tap Make an agent, or ask me.",
            ),
        ]
        .into_iter()
        .map(row)
        .collect();
    }
    let cfg = crate::providers::load_config(home).ok();
    let pictures = cfg
        .as_ref()
        .is_some_and(|c| matches!(c.image_client(home), Ok(Some(_))));
    let calls = cfg
        .as_ref()
        .is_some_and(|c| c.realtime_vendor(home).is_ok());
    [
        (
            vilago_core::Verb::Do,
            "pictures",
            "Tap Add OpenRouter to paste its key in Setup, or ask me. Then I can make \
             pictures.",
        ),
        (
            vilago_core::Verb::Do,
            "live calls",
            // Its key makes pictures too (#2219).
            "Tap Add OpenAI to paste its key in Setup, or ask me. Then you can call me, and \
             I can make pictures with it too.",
        ),
        (
            vilago_core::Verb::Do,
            "chat",
            "Choose what it is for and what it runs on: tap Make an agent, or ask me.",
        ),
    ]
    .into_iter()
    .filter(|(_, pointer, _)| match *pointer {
        "pictures" => !pictures,
        "live calls" => !calls,
        _ => true,
    })
    .map(row)
    .collect()
}

/// **The title an onboarding row is raised with** (#533): what the chat line
/// and the card say, "j1 asked Yuki: add a key for pictures", where the
/// pointer alone would say "pictures".
fn onboarding_title(pointer: &str) -> String {
    match pointer {
        "pictures" => "add a key for pictures",
        "live calls" => "add a key for live calls",
        "chat" => "make a new agent",
        "email and calendar" => "connect email and calendar",
        "ideas" => "learn about ideas",
        "another agent" => "add another agent",
        other => other,
    }
    .to_string()
}

/// **The flow in the Tasks app an onboarding row's button opens** (#804):
/// the row that asks for a key opens that provider's setup, the rows for
/// another agent open New agent, email and calendar open Gmail & Calendar's
/// setup, and ideas open the Ideas list (#1001).
fn onboarding_opens(pointer: &str) -> Option<String> {
    match pointer {
        "pictures" => Some("setup-openrouter"),
        "live calls" => Some("setup-openai"),
        "chat" | "another agent" => Some("new-agent"),
        "email and calendar" => Some("setup-gmail"),
        "ideas" => Some("ideas"),
        _ => None,
    }
    .map(str::to_string)
}

/// What the first agent is told when it arrives.
///
/// **The agent says hello in its own words now** (owner, 2026-09-19; #87's
/// persona landed): the harness composes the situation, not the sentence. The
/// three jobs the fixed greeting had live in the prompt -- who it is talking
/// to, that this chat is theirs alone, and where the things to set up are.
pub(crate) fn pairing_prompt(human: &str) -> String {
    format!(
        "[you have just been connected with {human}, the person you work for]\n\n\
         Say hello in two or three sentences: {HELLO_NAME}; that this chat is just \
         the two of you; and that the board here has a few things they can ask you \
         to set up. Do not ask a question and do not offer a list of things you \
         could do -- they will tell you what they want."
    )
}

/// **How an agent introduces itself** (owner, 2026-09-24): "my serial number
/// is j3 and my name is Tri", and that its person can rename it. Both halves
/// are already in its system prompt (`{name}` and `{serial}`), so the harness
/// names neither here -- the words are the agent's.
pub(crate) const HELLO_NAME: &str = "your serial number and your name, as your instructions give \
     them, and that they can give you a different name if they like -- your serial \
     number stays";

/// What a newly created agent is told before it says hello to its person.
pub(crate) fn created_prompt(human: &str, asked_by: &str, purpose: &str) -> String {
    let why = if purpose.is_empty() {
        "They did not say what for.".to_string()
    } else {
        format!("They asked for it because: {purpose}")
    };
    format!(
        "[you have just been created, at {human}'s request, by {asked_by}]\n\n{why}\n\n\
         Say hello to {human} in two or three sentences: {HELLO_NAME}; and what you \
         are here to do. Do not ask a question and do not offer a list of things you \
         could do -- they will tell you what they want."
    )
}

/// The agent's own first message to its person, in their 1:1.
///
/// **A real turn, not a line the harness composed.** The persona is what
/// speaks, and the reply is recorded in the conversation's timeline as the
/// agent's own `TurnOutcome` and `Delivery`, so its next turn is answering
/// something it can see rather than one that is not there.
///
/// The chat is made when securejoin has not: a message needs one, and for a
/// created agent the person has never written here. `reach_conv` is the same
/// resolution the board uses, so both find the same chat.
///
/// `lanes`: the chat's lane is held for the turn (#1533, C1), as a walk holds
/// it, when the turn runs beside the loop. Nothing before the turn counts as
/// a try of a new agent's hello (`provision::NotThereYet`).
pub(crate) async fn first_turn_in_dm(
    home: &Path,
    accounts: &impl crate::accounts::ContextOf,
    st: &State,
    key: &InstanceKey,
    human_addr: &str,
    prompt: &str,
    lanes: Option<&crate::cli::Lanes>,
) -> Result<String> {
    use crate::provision::not_there_yet;
    let inst = st
        .registry
        .instances
        .iter()
        .find(|i| i.key() == *key)
        .with_context(|| format!("{key} is not in the registry"))
        .map_err(not_there_yet)?
        .clone();
    let ctx = accounts
        .context_of(inst.account)
        .context("agent account")
        .map_err(not_there_yet)?;
    let conv = ConvId::direct(&addr(&ctx).await.map_err(not_there_yet)?, human_addr);
    let chat = match reach_conv(&ctx, &st.registry, &conv)
        .await
        .map_err(not_there_yet)?
    {
        Some(c) => c,
        None => {
            // **By their key** (#655, D4).
            let contact = crate::rooms::person_contact(&ctx, &st.registry, &key.human)
                .await
                .with_context(|| format!("{key} holds no contact with {}'s key yet", key.human.0))
                .map_err(not_there_yet)?;
            crate::dc::ChatId::create_for_contact(&ctx, contact)
                .await
                .map_err(not_there_yet)?
        }
    };
    let _lane = match lanes {
        Some(l) => Some(
            l.lock(crate::rooms::lane_key_for("", inst.account, chat))
                .await,
        ),
        None => None,
    };

    // The agent's own account is the only one the room is read from.
    let own: AccountMap = [(inst.account, ctx.clone())].into_iter().collect();
    let reply = take_turn_bounded(Turn {
        room: InRoom::read(vilago_home::here::Here::new(home, &own, st), &inst, &conv)
            .await
            .for_phase(&own, st, &inst, &conv, &Phase::Answer)
            .await,
        home,
        key,
        conv: &conv,
        conv_name: &inst.human.0,
        turn: vilago_core::TurnId::generated("first-message"),
        // The person asked for this, so the turn is on their authority.
        requester: Requester::Owner,
        unattended: false,
        // NO HISTORY, and this is the whole difference between a first message
        // and a reply. MEASURED on the live rig with `introduce`: given the
        // room's last 40 events, a new agent answered the thread that was
        // already running instead of saying who it was. A first turn has seen
        // nothing, so it is handed nothing.
        tail: &[],
        offer: false,
        prompt: Some(prompt.to_string()),
        phase: Phase::Answer,
        activity: std::sync::Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
            std::time::Instant::now(),
            turn_seed(),
        ))),
    })
    .await?;
    if reply.trim().is_empty() {
        bail!("{key} produced no first message");
    }

    let timeline = Timeline::open(home, &conv)?;
    let turn = timeline.append(
        Actor::Agent {
            instance: key.clone(),
        },
        None,
        EventKind::TurnOutcome {
            instance: key.clone(),
            reply: Some(reply.clone()),
            ok: true,
            note: None,
            usage: None,
        },
    )?;
    crate::dc::send_text(&ctx, chat, reply.clone()).await?;
    timeline.append(
        Actor::Agent {
            instance: key.clone(),
        },
        Some(turn.seq),
        EventKind::Delivery {
            to: inst.human.0.clone(),
            rung: Rung::Read,
            summary: first_line(&reply),
        },
    )?;
    Ok(reply)
}

/// A created agent says hello to its person, in their 1:1.
///
/// **This is where a new agent starts unless the room was asked for** (owner,
/// 2026-09-19): a person meets it the way they met their first agent, and the
/// chat it was asked in hears about it from the agent that asked.
pub(crate) async fn first_contact(
    home: &Path,
    accounts: &impl crate::accounts::ContextOf,
    st: &State,
    key: &InstanceKey,
    req: &vilago_core::Pending,
    lanes: Option<&crate::cli::Lanes>,
) -> Result<()> {
    let human = st
        .registry
        .humans
        .iter()
        .find(|h| h.id == req.human)
        .with_context(|| format!("no human {:?}", req.human.0))?
        .clone();
    let address = human
        .addresses
        .first()
        .context("the human has no address")?;
    let prompt = created_prompt(&human.display, &req.asked_by.0, &req.purpose);
    first_turn_in_dm(home, accounts, st, key, address, &prompt, lanes).await?;
    Ok(())
}

/// Write an agent's `definition.toml`: a persona, with **no `tools` key** -- so the grant is `Grant::Everything`,
/// exactly what an agent with no definition had.
///
/// **Serialised with `toml`, not assembled with `format!`.** A created agent's
/// persona is model-written and may contain a quote or a backslash; a
/// hand-rolled `"""` block breaks on the first one it meets, and the failure is
/// a definition that refuses to parse at boot.
pub(crate) fn write_definition(
    home: &Path,
    key: &InstanceKey,
    persona: &str,
    why: &str,
) -> Result<PathBuf> {
    let dir = instance_dir(home, key);
    std::fs::create_dir_all(&dir)?;
    let path = vilago_core::Definition::path(&dir);
    let mut table = toml::value::Table::new();
    table.insert("persona".into(), persona.to_string().into());
    let body = toml::to_string(&toml::Value::Table(table))?;
    let text = format!(
        "# {why}\n# `vilago prompt {}` renders what this produced.\n{body}",
        key.agent.0
    );
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

/// **A new agent's definition from the Job its person wrote in the Tasks
/// app** (#804): the title as its `role`, the details as its `persona`.
pub(crate) fn write_job_definition(
    home: &Path,
    key: &InstanceKey,
    job: &vilago_core::Job,
) -> Result<PathBuf> {
    let dir = instance_dir(home, key);
    std::fs::create_dir_all(&dir)?;
    let path = vilago_core::Definition::path(&dir);
    let mut table = toml::value::Table::new();
    table.insert("role".into(), job.title.clone().into());
    table.insert("persona".into(), job.details.clone().into());
    let body = toml::to_string(&toml::Value::Table(table))?;
    let text = format!(
        "# Written by the harness from the Job its person wrote in the Vilago app.\n\
         # `vilago prompt {}` renders what this produced.\n{body}",
        key.agent.0
    );
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

/// **An envoy's tools, in its definition** (#971 PR 3a): `ENVOY_ALLOWS` less
/// its notes tools (`ENVOY_NOTES_TOOLS`), as the `tools` an older build
/// still enforces (`Grant::Only`) after a rollback that forgets the kind. A
/// build with envoys reads the kind instead (`grant_of`). Added to the
/// definition its Job or persona wrote, or a definition of its own.
pub(crate) fn grant_envoy_tools(home: &Path, key: &InstanceKey) -> Result<()> {
    let dir = instance_dir(home, key);
    std::fs::create_dir_all(&dir)?;
    let path = vilago_core::Definition::path(&dir);
    let mut table: toml::value::Table = match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).with_context(|| format!("reading {}", path.display()))?,
        // Only a missing definition starts afresh: one that can't be read is
        // an error, never replaced (deploy's review of #1128, M4).
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => toml::value::Table::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let tools: Vec<toml::Value> = vilago_tools::ENVOY_ALLOWS
        .iter()
        .filter(|t| !vilago_tools::ENVOY_NOTES_TOOLS.contains(t))
        .map(|t| toml::Value::String(t.to_string()))
        .collect();
    table.insert("tools".into(), toml::Value::Array(tools));
    let body = toml::to_string(&toml::Value::Table(table))?;
    let text = format!(
        "# An envoy's definition (#971): its tools are an envoy's, here as well as by its kind.\n\
         # `vilago prompt {}` renders what this produced.\n{body}",
        key.agent.0
    );
    vilago_core::atomic::replace(&path, text.as_bytes(), None)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// Write the first agent's definition, once.
///
/// **Never over an existing file.** An operator who has edited it owns it, and
/// a harness that rewrote it at boot would be undoing their work; the boot
/// check is what refuses one that will not parse.
pub(crate) fn seed_persona(home: &Path, key: &InstanceKey) -> Result<()> {
    let path = vilago_core::Definition::path(&instance_dir(home, key));
    if path.exists() {
        return Ok(());
    }
    let written = write_definition(
        home,
        key,
        FIRST_AGENT_PERSONA.trim(),
        "Written by the harness when this agent's owner paired. This is where a persona lives (ADR 0003), and it is yours to edit.",
    )?;
    println!("vilago: wrote {key}'s persona to {}", written.display());
    Ok(())
}

/// Everything that happens the moment an owner exists: the board, the card and
/// the agent's hello.
///
/// Ordered so the person reads it as one arrival: the rows first, the card
/// carrying them second, the agent's own hello last -- the hello points at the
/// card, so one sent before it would point at nothing.
pub(crate) async fn welcome_owner(
    home: &Path,
    accounts: &Accounts,
    st: &State,
    human: &Joined,
    key: &InstanceKey,
) -> Result<()> {
    let inst = st
        .registry
        .instances
        .iter()
        .find(|i| i.key() == *key)
        .with_context(|| format!("{key} was registered but is not in the registry"))?
        .clone();
    let ctx = accounts
        .get_account(inst.account)
        .context("agent account")?;

    // **Before the first turn, so the agent's hello is already its own.** The
    // persona is what speaks in `first_turn_in_dm`; writing it after would
    // arrive one turn late.
    seed_persona(home, key)?;

    let conv = ConvId::direct(&addr(&ctx).await?, &human.address);
    let tasks = vilago_core::Tasks::open(home)?;
    let operator = st.registry.is_operator(&inst.human);
    for (verb, pointer, note) in onboarding_rows(home, operator) {
        let title = onboarding_title(&pointer.0);
        let opens = onboarding_opens(&pointer.0);
        tasks.create_checked(
            vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(vilago_core::Party::Agent {
                    instance: key.clone(),
                }),
                verb,
                pointer,
                to: vilago_core::Party::Human {
                    human: inst.human.clone(),
                },
                note: Some(note),
                title: Some(title),
                // **Theirs**: the rows that set up their own agent.
                for_whom: Some(vilago_core::ForWhom::Person {
                    human: inst.human.clone(),
                    unattended: false,
                    call_when_done: false,
                }),
                opens,
                ..Default::default()
            },
            |_| Ok(()),
        )?;
    }
    refresh_board(home, &account_snapshot(accounts), st, &conv, &[]).await?;

    // **No AI yet** (#2123): no hello, which would need one. The Board opens
    // on Setup instead, where the person chooses one; their first message is
    // told the same, once (`turn_failed`).
    if no_ai_yet(home, &inst.human) {
        crate::board::open_line(
            home,
            &account_snapshot(accounts),
            st,
            key,
            crate::turn_failed::CHOOSE_LINE,
            crate::turn_failed::CHOOSE_HREF,
        )
        .await?;
        return Ok(());
    }
    first_turn_in_dm(
        home,
        accounts,
        st,
        key,
        &human.address,
        &pairing_prompt(&human.display),
        None,
    )
    .await?;
    Ok(())
}

/// **Whether `human` has no AI at all to run on** (#2123): an install set up
/// with none, and nothing of their own yet. A config that doesn't load says
/// nothing here.
fn no_ai_yet(home: &Path, human: &vilago_core::HumanId) -> bool {
    crate::providers::load_config(home).is_ok_and(|cfg| {
        matches!(
            crate::providers::nothing_to_run_on(home, &cfg, human),
            Ok(true)
        )
    })
}

/// What to call a person on screen.
///
/// **Their display name, and their id only if they have none.** `vilago say`
/// used to print a hardcoded `const HUMAN: &str = "yuki"`, so every install
/// said "sent as yuki" whoever was running it; it then printed
/// `humans.first()`, which is arbitrary the moment there are two people. The
/// caller now says which person it means, which is the only version of this
/// that stays right.
pub(crate) fn display_of(humans: &vilago_core::Humans, who: &vilago_core::HumanId) -> String {
    humans
        .humans
        .iter()
        .find(|h| &h.id == who)
        .map(|h| h.display.clone())
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(|| who.0.clone())
}

/// Mints another invite and waits for someone to scan it.
pub(crate) async fn invite(home: &Path) -> Result<()> {
    let st = crate::state::current(home)?;
    let mut accounts = Accounts::new(home.join("accounts"), true).await?;
    let human = st
        .registry
        .humans
        .first()
        .context("no humans — run `vilago pitch` first")?;
    let creator = st
        .registry
        .first_agent_of(&human.id)
        .context("this human has no agents")?
        .clone();
    let ctx = accounts
        .get_account(creator.account)
        .context("pa account")?;
    accounts.start_io().await;
    let joined = await_owner(&accounts, &ctx, creator.account).await?;
    println!("\n{} <{}> joined.", joined.display, joined.address);
    println!("Note: v1 serves ONE human, so this does not add a second one — see ADR 0001.");
    accounts.stop_io().await;
    Ok(())
}

/// **The chatmail relay a new account on `home` is made on**: `chatmail` in
/// its `config.toml`, which `vilago setup` writes. A home with no
/// `config.toml`, or one that names none -- an install set up before setup
/// wrote it, or a `pitch` rig -- uses [`chatmail_default`](crate::state::chatmail_default).
pub(crate) fn chatmail(home: &Path) -> Result<String> {
    if crate::config::Config::path(home).exists() {
        if let Some(d) = crate::providers::load_config(home)?.chatmail {
            return Ok(d);
        }
    }
    crate::state::chatmail_default()
}

/// **A new account on `home`'s chatmail relay** ([`chatmail`]), set up to
/// send and receive as `name`.
pub(crate) async fn configure(home: &Path, ctx: &Context, name: &str) -> Result<()> {
    let relay = chatmail(home)?;
    // **No test makes a real account.** A relay under `.invalid` (RFC 2606)
    // resolves nowhere, so a test can follow this far and fail at the lookup;
    // any other would be an account made on a real relay by `cargo test`.
    #[cfg(test)]
    assert!(
        relay.ends_with(".invalid"),
        "a test asked chatmail relay {relay} for a real account"
    );
    let out = std::process::Command::new("curl")
        .args(["-sS", "-X", "POST", &format!("https://{relay}/new")])
        .output()
        .with_context(|| format!("asking chatmail relay {relay} for an account"))?;
    let body = String::from_utf8_lossy(&out.stdout);
    // Parse properly. A hand-rolled scan for the next quote looks fine and is
    // WRONG for any password containing " or \\ — chatmail generates from a
    // wide character set, so it truncates the password intermittently and the
    // failure surfaces as IMAP "[AUTHENTICATIONFAILED] Authentication failed",
    // which reads as a server problem. MEASURED: it cost one provisioning run.
    let doc: serde_json::Value = serde_json::from_str(body.trim()).with_context(|| {
        format!(
            "chatmail relay {relay}: /new returned non-JSON: {body:?} ({})",
            String::from_utf8_lossy(&out.stderr).trim()
        )
    })?;
    let email = doc["email"]
        .as_str()
        .context("chatmail /new: no email")?
        .to_string();
    let pw = doc["password"]
        .as_str()
        .context("chatmail /new: no password")?
        .to_string();
    if email.is_empty() || pw.is_empty() {
        bail!("chatmail /new returned empty credentials");
    }
    ctx.set_config(Config::Addr, Some(&email)).await?;
    ctx.set_config(Config::MailPw, Some(&pw)).await?;
    ctx.set_config(Config::Displayname, Some(name)).await?;
    ctx.set_config(Config::MdnsEnabled, Some("1")).await?;
    // Deliberately NOT a bot: a bot account auto-accepts contact requests and
    // would bypass the admission gate the trust model rests on.
    ctx.set_config(Config::Bot, Some("0")).await?;
    // **Who may make this agent's phone ring.** Set rather than inherited: it
    // is dc-core's default today (`calls.rs:804`) and a default that decides
    // who can reach an agent is not a thing to leave to an upstream bump.
    //
    // `Contacts` is the strongest of the three dc-core offers -- the options
    // are Everybody, Contacts and Nobody, and there is **no way to say "only
    // this person"**. `Nobody` would silence the owner too. So this stops an
    // unaccepted contact request from ringing at all (`calls.rs:363`, where
    // `Blocked::Request` returns false), and `take_or_decline_call` is the
    // owner-only gate: an accepted contact who is not this agent's person gets
    // `end_call` in about a second rather than the 120 the window allows.
    ctx.set_config(
        Config::WhoCanCallMe,
        Some(&(crate::dc::WhoCanCallMe::Contacts as u8).to_string()),
    )
    .await?;
    ctx.configure().await.context("configure")?;
    Ok(())
}

pub(crate) async fn addr(ctx: &Context) -> Result<String> {
    // dc-core 2.66 dropped `Config::ConfiguredAddr`. The primary address is the
    // first transport's, and asking for it on an account with none is an
    // error where the old key read `None`: still "" here.
    Ok(ctx.get_primary_self_addr().await.unwrap_or_default())
}

/// **Record an agent from its own account** (#655, D7): the address it sends
/// from and the key it signs with, both read from `ctx`. Every place that
/// makes an instance comes through here, so no agent is recorded without the
/// key the other agents recognise it by. dc-core makes the account's key on
/// first use if it has none yet.
pub(crate) async fn add_agent(
    registry: &mut vilago_core::Humans,
    human: &vilago_core::HumanId,
    name: &str,
    account: u32,
    ctx: &Context,
    kind: vilago_core::AgentKind,
) -> Result<()> {
    registry.add_instance(human, name, account, &addr(ctx).await?);
    // **An envoy is one from the start** (#971 PR 3a), before its profile
    // note is written below.
    registry.set_instance_kind(&InstanceKey::new(&human.0, name), kind);
    // **Its name from the list, stored** (#2222), as if its person had given
    // it: the next one not taken, for an ordinary agent. An envoy's follows
    // its group, and one past the hundredth keeps the number word.
    registry.give_list_name(&InstanceKey::new(&human.0, name));
    let key = crate::rooms::own_key(ctx)
        .await
        .with_context(|| format!("{name}'s account has no key"))?;
    registry.set_instance_key(&InstanceKey::new(&human.0, name), &key);
    // **Named and noted now** (#982 minors), not at the next boot: its hello,
    // sent mid-run, carries the note.
    let key = InstanceKey::new(&human.0, name);
    let inst = registry
        .instances
        .iter()
        .find(|i| i.key() == key)
        .cloned()
        .context("the agent just added")?;
    // Logged, not failed (#990 minors review): the agent is registered, and
    // the next boot names it; failing here would orphan an account.
    if let Err(e) = crate::names::name_account(ctx, registry, &inst).await {
        eprintln!("vilago: {name} is registered but not named yet: {e:#}");
    }
    Ok(())
}

/// **An agent is named and noted when it is registered** (#982 minors): its
/// name and its profile note ("Yuki's agent") from the moment it exists, not
/// from the next boot -- its hello, sent mid-run, carries the note.
#[cfg(test)]
mod an_agent_registered {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_is_named_and_noted_when_it_is_registered() {
        let (_accounts, ctx) = crate::a_real_dc_core_account::one().await;
        crate::dc::give_test_address(&ctx, "j2@example.org")
            .await
            .expect("its address");
        let mut reg = vilago_core::Humans::default();
        let yuki = reg.add_human("yuki", "Yuki", "yuki@x");
        add_agent(
            &mut reg,
            &yuki,
            "j2",
            1,
            &ctx,
            vilago_core::AgentKind::Agent,
        )
        .await
        .unwrap();
        let get = |c| {
            let ctx = ctx.clone();
            async move { ctx.get_config(c).await.unwrap() }
        };
        let name = get(deltachat::config::Config::Displayname).await;
        assert!(name.as_deref() == Some("Ariel - j2"), "{name:?}");
        assert_eq!(
            get(deltachat::config::Config::Selfstatus).await.as_deref(),
            Some("Yuki's agent")
        );
    }
}

/// **An agent may not be in a room its own person is not in** — ADR 0001 §5,
/// #123.
#[cfg(test)]
mod where_an_agent_may_be {
    use super::*;
    use crate::a_real_dc_core_account::one as an_account;
    use deltachat::chat;
    use deltachat::contact::ContactId;

    /// **Somebody with a key of their own** (#655): an account of theirs at
    /// `addr`, whose card `ctx` imports, so `ctx` holds a key-contact for
    /// them. The account, kept alive by the caller; their contact on `ctx`;
    /// their key.
    async fn someone(
        ctx: &Context,
        addr: &str,
    ) -> (deltachat::accounts::Accounts, ContactId, String) {
        // Importing a card needs `ctx`'s own key, which needs an address.
        if ctx.get_primary_self_addr().await.is_err() {
            crate::dc::give_test_address(ctx, "observer@example.org")
                .await
                .expect("an address");
        }
        let (accounts, theirs) = an_account().await;
        crate::dc::give_test_address(&theirs, addr)
            .await
            .expect("their address");
        let card = deltachat::contact::make_vcard(&theirs, &[ContactId::SELF])
            .await
            .expect("their card");
        let id = *deltachat::contact::import_vcard(ctx, &card)
            .await
            .expect("their card imported")
            .first()
            .expect("their contact");
        let key = crate::rooms::own_key(&theirs).await.expect("their key");
        (accounts, id, key)
    }

    /// An encrypted group on `ctx` holding these contacts. Key-contacts only:
    /// an address-only contact is nobody since #655, and an encrypted group
    /// admits only key-contacts anyway.
    async fn a_room_holding(ctx: &Context, people: &[ContactId]) -> ChatId {
        let id = chat::create_group(ctx, "a room").await.expect("group");
        for c in people {
            chat::add_contact_to_chat(ctx, id, *c).await.expect("add");
        }
        id
    }

    /// Yuki and Sam, known by these keys.
    fn two_people(yuki: &str, sam: &str) -> vilago_core::Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .at("yuki@example.org")
            .key(yuki)
            .person("sam")
            .at("sam@example.org")
            .key(sam)
            .build()
    }

    fn yuki() -> vilago_core::HumanId {
        vilago_core::HumanId("yuki".into())
    }

    fn sam() -> vilago_core::HumanId {
        vilago_core::HumanId("sam".into())
    }

    /// The ordinary case, and the one that must not regress: an agent in a room
    /// with its own person carries on exactly as before.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_reads_a_room_its_person_is_in() {
        let (_a, ctx) = an_account().await;
        let (_j, yuki_c, yuki_k) = someone(&ctx, "yuki@example.org").await;
        let (_s, sam_c, sam_k) = someone(&ctx, "sam@example.org").await;
        let reg = two_people(&yuki_k, &sam_k);
        let room = a_room_holding(&ctx, &[yuki_c, sam_c]).await;
        assert_eq!(
            its_human_is_here(&ctx, room, &reg, &yuki()).await,
            Some(true)
        );
    }

    /// **The case this exists for.** Sam's agent, in a room Sam is not in;
    /// Yuki's agent is welcome there.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_is_refused_a_room_its_person_is_not_in() {
        let (_a, ctx) = an_account().await;
        let (_j, yuki_c, yuki_k) = someone(&ctx, "yuki@example.org").await;
        let (_s, _, sam_k) = someone(&ctx, "sam@example.org").await;
        let reg = two_people(&yuki_k, &sam_k);
        let yukis_room = a_room_holding(&ctx, &[yuki_c]).await;
        assert_eq!(
            its_human_is_here(&ctx, yukis_room, &reg, &sam()).await,
            Some(false),
            "Sam is not in it, so Sam's agent may not be either"
        );
        assert_eq!(
            its_human_is_here(&ctx, yukis_room, &reg, &yuki()).await,
            Some(true)
        );
    }

    /// **A person whose address moved is still their own person.**
    ///
    /// dc-core rewrites a contact's address on every inbound message and looks
    /// the contact up by fingerprint, so an address is metadata that follows
    /// the key. Matching on the address would make somebody a stranger the
    /// first time theirs changed -- and here a stranger is somebody their own
    /// agent stops hearing, in every room, silently.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_person_is_found_by_key_when_their_address_has_changed() {
        let (_a, ctx) = an_account().await;
        let (_j, yuki_c, yuki_k) = someone(&ctx, "new@example.org").await;
        let mut reg = vilago_core::Humans::default();
        let yuki = reg.add_human("yuki", "Yuki", "old@example.org");
        reg.note_key(&yuki, &yuki_k, "old@example.org");
        reg.add_human("sam", "Sam", "sam@example.org");
        let room = a_room_holding(&ctx, &[yuki_c]).await;
        assert!(reg.person_by_recorded_address("new@example.org").is_none());
        assert_eq!(
            its_human_is_here(&ctx, room, &reg, &yuki).await,
            Some(true),
            "the key is the identity; the address follows it"
        );
    }

    /// **Another key carrying Yuki's address is not Yuki** (#655), and a room
    /// holding it is not one Yuki's agent may be in.
    #[tokio::test(flavor = "multi_thread")]
    async fn another_key_under_a_persons_address_is_not_them() {
        let (_a, ctx) = an_account().await;
        let (_j, yuki_c, yuki_k) = someone(&ctx, "yuki@example.org").await;
        let (_o, other_c, other_k) = someone(&ctx, "yuki@example.org").await;
        assert_ne!(yuki_k, other_k, "two keys");
        let mut reg = vilago_core::Humans::default();
        let yuki = reg.add_human("yuki", "Yuki", "yuki@example.org");
        reg.note_key(&yuki, &yuki_k, "yuki@example.org");
        let theirs = a_room_holding(&ctx, &[other_c]).await;
        assert_eq!(
            its_human_is_here(&ctx, theirs, &reg, &yuki).await,
            Some(false)
        );
        let his = a_room_holding(&ctx, &[yuki_c]).await;
        assert_eq!(its_human_is_here(&ctx, his, &reg, &yuki).await, Some(true));
    }

    /// **`person_is_in` goes by key** (#655): a group holding a member with
    /// Yuki's address under another key does not hold Yuki; one holding his key
    /// does. It decides where a wake for a row may be said.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_person_is_in_a_room_only_by_their_key() {
        let (_a, ctx) = an_account().await;
        let (_j, yuki_c, yuki_k) = someone(&ctx, "yuki@example.org").await;
        let (_o, other_c, _) = someone(&ctx, "yuki@example.org").await;
        let mut reg = vilago_core::Humans::default();
        let yuki = reg.add_human("yuki", "Yuki", "yuki@example.org");
        reg.note_key(&yuki, &yuki_k, "yuki@example.org");
        let conv_of = |chat: ChatId| {
            let ctx = ctx.clone();
            async move {
                vilago_core::ConvId(
                    chat::Chat::load_from_db(&ctx, chat)
                        .await
                        .expect("the group")
                        .grpid,
                )
            }
        };
        let theirs = conv_of(a_room_holding(&ctx, &[other_c]).await).await;
        assert!(!crate::rooms::person_is_in(&ctx, &reg, &theirs, &yuki).await);
        let his = conv_of(a_room_holding(&ctx, &[yuki_c]).await).await;
        assert!(crate::rooms::person_is_in(&ctx, &reg, &his, &yuki).await);
    }

    /// **With one person on the install too, a room without them is refused**
    /// (#655, Yuki 2026-10-01). This test used to pin the opposite: that with
    /// one person registered, a room holding somebody else was not a question,
    /// answered without asking dc-core. That is what let a stranger's
    /// one-to-one take turns.
    #[tokio::test(flavor = "multi_thread")]
    async fn with_one_person_a_room_without_them_is_refused() {
        let (_a, ctx) = an_account().await;
        let (_j, yuki_c, yuki_k) = someone(&ctx, "yuki@example.org").await;
        let (_n, ann_c, _) = someone(&ctx, "ann@example.org").await;
        let mut reg = vilago_core::Humans::default();
        let yuki = reg.add_human("yuki", "Yuki", "yuki@example.org");
        reg.note_key(&yuki, &yuki_k, "yuki@example.org");
        let somebody_elses = a_room_holding(&ctx, &[ann_c]).await;
        assert_eq!(
            its_human_is_here(&ctx, somebody_elses, &reg, &yuki).await,
            Some(false)
        );
        // The positive control: the same one-person registry, a room with Yuki.
        let his = a_room_holding(&ctx, &[yuki_c]).await;
        assert_eq!(its_human_is_here(&ctx, his, &reg, &yuki).await, Some(true));
    }

    /// A room holding nobody the registry knows is not a room anybody's agent
    /// may be in.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_room_of_strangers_admits_nobodys_agent() {
        let (_a, ctx) = an_account().await;
        let (_j, _, yuki_k) = someone(&ctx, "yuki@example.org").await;
        let (_s, _, sam_k) = someone(&ctx, "sam@example.org").await;
        let (_x, stranger_c, _) = someone(&ctx, "stranger@example.org").await;
        let reg = two_people(&yuki_k, &sam_k);
        let room = a_room_holding(&ctx, &[stranger_c]).await;
        assert_eq!(
            its_human_is_here(&ctx, room, &reg, &yuki()).await,
            Some(false)
        );
    }

    /// **A registration whose save fails leaves the loop's state untouched**
    /// (#1536, D1): `state.json` can't be written, so the registration is an
    /// error, and the person isn't registered in this process alone -- told
    /// nothing, retried never, and gone at the next start. Their account is
    /// still waiting, for the next try.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_registration_whose_save_fails_leaves_the_loops_state_untouched() {
        let (accounts, agent) = an_account().await;
        crate::dc::give_test_address(&agent, "p2@example.org")
            .await
            .expect("the agent's address");
        let (_j, yuki_c, _) = someone(&agent, "yuki@example.org").await;
        let scan = deltachat::EventType::SecurejoinInviterProgress {
            contact_id: yuki_c,
            chat_id: ChatId::new(0),
            chat_type: deltachat::constants::Chattype::Single,
            progress: 1000,
        };
        let joined = joined_from(&accounts, agent.get_id(), &scan)
            .await
            .expect("read")
            .expect("a scan that finished");
        let home = vilago_core::test_support::scratch("pairing-unsaved");
        crate::state::waiting_for(&home, agent.get_id(), None).unwrap();
        // A folder, with something in it, where `state.json` goes.
        std::fs::create_dir_all(crate::state::state_path(&home).join("in-the-way")).unwrap();
        let mut st = State::default();
        register_owner(&home, &accounts, &mut st, &[agent.get_id()], &joined)
            .await
            .expect_err("the save failed");
        assert!(
            st.registry.humans.is_empty() && st.registry.instances.is_empty(),
            "registered in memory only: {:?}",
            st.registry.humans
        );
        assert!(
            crate::state::onboarding_on_disk(&home)
                .pending_accounts
                .contains(&agent.get_id()),
            "no longer waiting, for a registration that wasn't kept"
        );
    }

    /// **Pairing records the key, and the first message finds them by it**
    /// (#655). `joined_from` reads the key of the contact the securejoin
    /// verified, `register_owner` records it, and that person is in their
    /// one-to-one with the agent from the start -- with one person on the
    /// install, where nothing short-cuts the check any more.
    ///
    /// The securejoin handshake itself is not run: the event it ends with is
    /// built from a contact the agent holds, which is what a completed one
    /// leaves.
    #[tokio::test(flavor = "multi_thread")]
    async fn pairing_records_the_key_and_the_first_message_finds_them_by_it() {
        let (accounts, agent) = an_account().await;
        crate::dc::give_test_address(&agent, "p1@example.org")
            .await
            .expect("the agent's address");
        let (_j, yuki_c, yuki_k) = someone(&agent, "yuki@example.org").await;
        let scan = deltachat::EventType::SecurejoinInviterProgress {
            contact_id: yuki_c,
            chat_id: ChatId::new(0),
            chat_type: deltachat::constants::Chattype::Single,
            progress: 1000,
        };
        let joined = joined_from(&accounts, agent.get_id(), &scan)
            .await
            .expect("read")
            .expect("a scan that finished");
        assert_eq!(joined.key.as_deref(), Some(yuki_k.as_str()));

        let home = vilago_core::test_support::scratch("pairing-key");
        crate::state::waiting_for(&home, agent.get_id(), None).unwrap();
        let mut st = State::default();
        register_owner(&home, &accounts, &mut st, &[agent.get_id()], &joined)
            .await
            .expect("registered");
        // And off the pending list on disk, not only read as off it (#678).
        assert!(
            crate::state::onboarding_on_disk(&home)
                .pending_accounts
                .is_empty(),
            "{:?}",
            crate::state::onboarding_on_disk(&home)
        );
        let person = st
            .registry
            .human_by_key(Some(&yuki_k))
            .expect("known by the key from the scan")
            .id
            .clone();
        let dm = ChatId::create_for_contact(&agent, yuki_c)
            .await
            .expect("their one-to-one");
        assert_eq!(
            its_human_is_here(&agent, dm, &st.registry, &person).await,
            Some(true)
        );
    }

    /// **A new founder's id is their prefix** (#983), never made from their
    /// name or their address.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_founders_id_is_their_prefix() {
        let (accounts, agent) = an_account().await;
        crate::dc::give_test_address(&agent, "p1@example.org")
            .await
            .expect("the agent's address");
        let (_j, yuki_c, yuki_k) = someone(&agent, "yuki@example.org").await;
        let scan = deltachat::EventType::SecurejoinInviterProgress {
            contact_id: yuki_c,
            chat_id: ChatId::new(0),
            chat_type: deltachat::constants::Chattype::Single,
            progress: 1000,
        };
        let joined = joined_from(&accounts, agent.get_id(), &scan)
            .await
            .expect("read")
            .expect("a scan that finished");
        let home = vilago_core::test_support::scratch("founder-prefix-id");
        crate::state::waiting_for(&home, agent.get_id(), None).unwrap();
        let mut st = State::default();
        let key = register_owner(&home, &accounts, &mut st, &[agent.get_id()], &joined)
            .await
            .expect("registered");
        let yuki = st
            .registry
            .human_by_key(Some(&yuki_k))
            .expect("by key")
            .id
            .clone();
        assert_eq!(key.human, yuki);
        assert_eq!(yuki.0, st.registry.prefix_of(&yuki), "id = prefix");
        assert_eq!(yuki.0, "y");
    }

    /// **A scan by somebody already here is them, by their key** (#983):
    /// their agent is added to them, and nobody new is made.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_scan_by_somebody_already_here_is_registered_to_them_by_key() {
        let (accounts, agent) = an_account().await;
        crate::dc::give_test_address(&agent, "p2@example.org")
            .await
            .expect("the agent's address");
        let (_j, yuki_c, yuki_k) = someone(&agent, "yuki@example.org").await;
        let scan = deltachat::EventType::SecurejoinInviterProgress {
            contact_id: yuki_c,
            chat_id: ChatId::new(0),
            chat_type: deltachat::constants::Chattype::Single,
            progress: 1000,
        };
        let joined = joined_from(&accounts, agent.get_id(), &scan)
            .await
            .expect("read")
            .expect("a scan that finished");
        let home = vilago_core::test_support::scratch("scan-by-key");
        crate::state::waiting_for(&home, agent.get_id(), None).unwrap();
        let mut st = State::default();
        let yuki = st.registry.add_human("yuki", "Yuki", "yuki@example.org");
        assert!(st.registry.note_key(&yuki, &yuki_k, "yuki@example.org"));
        let key = register_owner(&home, &accounts, &mut st, &[agent.get_id()], &joined)
            .await
            .expect("registered");
        assert_eq!(key.human, yuki, "Yuki, by his key");
        assert_eq!(st.registry.humans.len(), 1, "nobody new");
    }

    /// **`vilago bind-key` binds a person's new key, and refuses while the
    /// service holds the accounts** (#655): the service writes `state.json`
    /// from memory and would undo the edit.
    #[tokio::test(flavor = "multi_thread")]
    async fn bind_key_binds_and_refuses_while_the_service_holds_the_accounts() {
        let home = vilago_core::test_support::scratch("bind-key");
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@example.org");
        save_state(&home, &st).expect("state.json");
        let fp = "0123456789ABCDEF0123456789ABCDEF01234567";
        {
            let _service = Accounts::new(home.join("accounts"), true)
                .await
                .expect("the service's hold");
            let e = bind_key(&home, "yuki", fp).await.unwrap_err();
            assert!(format!("{e:#}").contains("vilago run"), "{e:#}");
            assert!(load_state(&home).unwrap().registry.humans[0]
                .fingerprints
                .is_empty());
        }
        bind_key(&home, "yuki", fp).await.expect("bound");
        assert_eq!(
            load_state(&home).unwrap().registry.humans[0].fingerprints,
            [fp]
        );
    }
}

/// **What a scan on a pending account claims** — #120.
/// **Which relay an account is asked of.**
#[cfg(test)]
mod the_relay_asked {
    use super::*;

    /// **The one the install's config names**, read by `configure` from the
    /// home each time. The relay here is under `.invalid`, so the ask fails at
    /// the lookup and no account is made anywhere; `configure` refuses any
    /// other relay in a test.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_account_is_asked_of_the_relay_the_config_names() {
        let home = vilago_core::test_support::scratch("relay-asked");
        std::fs::create_dir_all(&home).unwrap();
        crate::config::write_private(
            &crate::config::Config::path(&home),
            "chatmail = \"vilago-test.invalid\"\n[providers.p]\nkind = \"openai-compatible\"\nbase_url = \"https://openrouter.ai/api/v1\"\napi_key_file = \"secrets/p\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let (_accounts, ctx) = crate::a_real_dc_core_account::one().await;
        let e = configure(&home, &ctx, "x").await.unwrap_err();
        assert!(format!("{e:#}").contains("vilago-test.invalid"), "{e:#}");
    }
}

#[cfg(test)]
mod admitting_a_second_person {
    use super::*;

    fn named(pairs: &[(u32, &str)]) -> std::collections::BTreeMap<u32, String> {
        pairs.iter().map(|(a, n)| (*a, n.to_string())).collect()
    }

    /// The first run. `pitch` mints two accounts and nobody has claimed either,
    /// so whoever scans one is the operator arriving and takes both — which is
    /// the reason two are minted.
    #[test]
    fn the_first_scan_takes_every_pending_account() {
        let (claimed, admitted) = scan_claims(&[7, 8], &named(&[]), 7);
        assert_eq!(claimed, vec![7, 8]);
        assert_eq!(admitted, None, "nobody admitted them; they are the first");
    }

    /// **The bug this exists to prevent.** Before #120 the scan branch took the
    /// whole pending list unconditionally, so a second person scanning their
    /// own invite would have walked off with every unclaimed account on the
    /// install — including any the operator had minted and not yet scanned.
    #[test]
    fn an_admitted_person_takes_only_their_own_account() {
        let (claimed, admitted) = scan_claims(&[7, 8, 9], &named(&[(8, "Sam")]), 8);
        assert_eq!(claimed, vec![8], "theirs, and nothing else that is pending");
        assert_eq!(admitted.as_deref(), Some("Sam"));
    }

    /// And the accounts they did not take are still pending afterwards, which
    /// is what lets two people be admitted before either has scanned.
    #[test]
    fn the_rest_of_the_pending_list_survives_an_admitted_scan() {
        let pending = vec![7, 8, 9];
        let (claimed, _) = scan_claims(&pending, &named(&[(8, "Sam"), (9, "Ann")]), 8);
        let left: Vec<u32> = pending
            .iter()
            .copied()
            .filter(|a| !claimed.contains(a))
            .collect();
        assert_eq!(left, vec![7, 9], "the operator's, and Ann's");
    }

    /// **A first-run scan does not swallow somebody else's admitted account.**
    ///
    /// Raised in review of #152 as unreachable: `admit` refuses until an
    /// operator exists, and registering the operator drains their own pending
    /// accounts, so an unclaimed account and an admitted one never coexist in
    /// the documented flow. True, and an argument from a sequence nothing
    /// enforces — re-running `pitch` or `setup` after admitting somebody would
    /// have made it reachable, and the symptom would be one person receiving
    /// another's agent.
    #[test]
    fn a_first_run_scan_leaves_an_admitted_account_alone() {
        // 7 is unclaimed, 8 was admitted for Sam and has not scanned yet.
        let (claimed, admitted) = scan_claims(&[7, 8], &named(&[(8, "Sam")]), 7);
        assert_eq!(claimed, vec![7], "not 8, which is spoken for");
        assert_eq!(admitted, None);
    }

    /// Onboarding written before `admitted_for` existed has pending accounts
    /// and no entries, which reads as "they are all the first run's" — the
    /// behaviour that install already had.
    #[test]
    fn state_written_before_this_field_behaves_as_it_did() {
        let o: crate::state::Onboarding =
            serde_json::from_str(r#"{"pending_accounts":[7,8]}"#).unwrap();
        assert!(o.admitted_for.is_empty());
        let (claimed, admitted) = scan_claims(&o.pending_accounts, &o.admitted_for, 7);
        assert_eq!(claimed, vec![7, 8]);
        assert_eq!(admitted, None);
    }
}

/// The first run's own facts: a pending state, the rows, and the greeting.
#[cfg(test)]
mod the_first_run {
    use super::*;
    use crate::prompt::system_prompt;
    use crate::prompt::who_for;
    use crate::state::lock_down_home;

    fn home() -> PathBuf {
        vilago_core::test_support::scratch("vilagofirstrun")
    }

    /// **A pending state grows no owner on load.** It has no humans, and
    /// nothing `load_state` does may invent one, or every fresh install has a
    /// bogus owner with an empty address before anybody has scanned anything.
    #[test]
    fn a_pending_state_does_not_grow_an_owner() {
        let h = home();
        std::fs::write(state_path(&h), r#"{"pending_accounts":[7]}"#).unwrap();
        let st = load_state(&h).unwrap();
        assert!(st.registry.humans.is_empty(), "{:?}", st.registry.humans);
        assert_eq!(
            crate::state::waiting(&h, &st.registry).pending_accounts,
            vec![7]
        );
    }

    /// **The dev rig's facts in `state.json` move out of it, once** (#678):
    /// merged into `devrig.json` -- a room by its grpid, a simulated person by
    /// their id -- with the first person's stand-in put in the map under the
    /// operator, and gone from `state.json`.
    #[test]
    fn the_dev_rigs_facts_in_state_json_move_to_their_own_file() {
        let h = home();
        crate::state::devrig(&h)
            .update(|r| {
                r.rooms.push(Room {
                    name: "kept".into(),
                    grpid: "g0".into(),
                })
            })
            .unwrap();
        let mut registry = vilago_core::Humans::default();
        registry.add_human("yuki", "Yuki", "yuki@x");
        let old = serde_json::json!({
            "registry": registry,
            "dev_human_account": 3,
            "dev_human_accounts": {"sam": 4},
            "rooms": [{"name": "main", "grpid": "g1"}, {"name": "kept", "grpid": "g0"}],
        });
        std::fs::write(state_path(&h), old.to_string()).unwrap();
        load_state(&h).unwrap();
        let r = crate::state::devrig(&h).load();
        assert_eq!(r.dev_human_account, 3);
        assert_eq!(r.dev_human_accounts.get("sam"), Some(&4));
        assert_eq!(
            r.dev_human_accounts.get("yuki"),
            Some(&3),
            "the operator's stand-in, put in the map"
        );
        assert_eq!(
            r.rooms.iter().map(|x| x.grpid.as_str()).collect::<Vec<_>>(),
            ["g0", "g1"],
            "merged by grpid, not doubled"
        );
        let on_disk: serde_json::Value =
            serde_json::from_slice(&std::fs::read(state_path(&h)).unwrap()).unwrap();
        for k in ["dev_human_account", "dev_human_accounts", "rooms"] {
            assert!(on_disk.get(k).is_none(), "{k}: {on_disk}");
        }
    }

    /// **Onboarding progress in `state.json` moves out of it, once** (#678):
    /// merged into `onboarding.json` with what that already lists, and
    /// `state.json` rewritten without it, so a second load moves nothing.
    #[test]
    fn pending_accounts_in_state_json_move_to_their_own_file() {
        let h = home();
        crate::state::waiting_for(&h, 9, None).unwrap();
        std::fs::write(
            state_path(&h),
            r#"{"pending_accounts":[7,8,9],"admitted_for":{"8":"Sam"}}"#,
        )
        .unwrap();
        load_state(&h).unwrap();
        let o = crate::state::onboarding_on_disk(&h);
        assert_eq!(o.pending_accounts, vec![9, 7, 8], "merged, not doubled");
        assert_eq!(o.admitted_for.get(&8).map(String::as_str), Some("Sam"));
        let on_disk: serde_json::Value =
            serde_json::from_slice(&std::fs::read(state_path(&h)).unwrap()).unwrap();
        assert!(on_disk.get("pending_accounts").is_none(), "{on_disk}");
        assert!(on_disk.get("admitted_for").is_none(), "{on_disk}");

        // Taken off the list since: a second load does not put it back.
        crate::state::no_longer_waiting(&h, &[7]).unwrap();
        load_state(&h).unwrap();
        assert_eq!(
            crate::state::onboarding_on_disk(&h).pending_accounts,
            vec![9, 8]
        );
    }

    /// **A pre-registry state is refused, not read** (#678): its owner is an
    /// address and an account in fields this build has dropped, and read
    /// they would sit in `rest` and never become a person. A legacy field
    /// left at its empty value holds nothing, and is not refused.
    #[test]
    fn a_pre_registry_state_is_refused() {
        let h = home();
        for (old, field) in [
            (r#"{"owner_addr":"yuki@x","agent_account":4}"#, "owner_addr"),
            (r#"{"agent_account":4}"#, "agent_account"),
            (r#"{"human_account":5}"#, "human_account"),
            (r#"{"room_grpid":"grp-1"}"#, "room_grpid"),
        ] {
            std::fs::write(state_path(&h), old).unwrap();
            let Err(e) = load_state(&h) else {
                panic!("{old} was read")
            };
            assert!(
                format!("{e:#}").contains(&format!("`{field}`")),
                "{old}: {e:#}"
            );
        }
        std::fs::write(
            state_path(&h),
            r#"{"owner_addr":"","agent_account":0,"human_account":0,"room_grpid":""}"#,
        )
        .unwrap();
        load_state(&h).unwrap();
    }

    /// **The rows a new owner is given are raised with titles** (#533), so
    /// the chat says "vw1 asked Yuki: add a key for pictures" and not "…:
    /// pictures". With neither pictures nor calls set up, all three, each
    /// with the Tasks app's flow its button opens (#804).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_first_rows_are_raised_with_titles() {
        let mut i = crate::hermetic::Install::new("welcome-titles", &[("yuki", &["vw1"])]).await;
        i.answer_with(|_, _| {
            std::sync::Arc::new(crate::hermetic::Says::new("hi"))
                as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let yuki = Joined {
            display: "Yuki".into(),
            address: crate::hermetic::address("yuki"),
            key: None,
        };
        welcome_owner(
            &i.home,
            i.agents_manager(),
            &i.st,
            &yuki,
            &InstanceKey::new("yuki", "vw1"),
        )
        .await
        .unwrap();
        let mut titles: Vec<(String, Option<String>)> = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .rows()
            .unwrap()
            .into_iter()
            .map(|r| (r.title.unwrap_or_default(), r.opens))
            .collect();
        titles.sort();
        let opens = |t: &str, o: &str| (t.to_string(), Some(o.to_string()));
        assert_eq!(
            titles,
            [
                opens("add a key for live calls", "setup-openai"),
                opens("add a key for pictures", "setup-openrouter"),
                opens("make a new agent", "new-agent"),
            ]
        );
    }

    /// **No AI yet, no hello** (#2123): the hello would need a model, so the
    /// welcome asks none, and the Board opens on Setup, where the person
    /// chooses one. Their rows are raised as ever.
    #[tokio::test(flavor = "multi_thread")]
    async fn with_no_ai_the_welcome_opens_setup_and_asks_no_model() {
        let mut i = crate::hermetic::Install::new("welcome-no-ai", &[("yuki", &["vw1"])]).await;
        std::fs::write(i.home.join("config.toml"), "[providers]\n").unwrap();
        let says = std::sync::Arc::new(crate::hermetic::Says::new("hi"));
        let s = says.clone();
        i.answer_with(move |_, _| {
            s.clone() as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let yuki = Joined {
            display: "Yuki".into(),
            address: crate::hermetic::address("yuki"),
            key: None,
        };
        let key = InstanceKey::new("yuki", "vw1");
        welcome_owner(&i.home, i.agents_manager(), &i.st, &yuki, &key)
            .await
            .unwrap();
        assert!(
            says.asks().is_empty(),
            "a model was asked for a hello: {:?}",
            says.asks().iter().map(|a| &a.message).collect::<Vec<_>>()
        );
        let lines =
            crate::board::test_lines::open_lines_of(&i.home, &i.accounts, &i.st.registry, &key)
                .await;
        assert_eq!(
            lines,
            [(
                crate::turn_failed::CHOOSE_LINE.to_string(),
                crate::turn_failed::CHOOSE_HREF.to_string()
            )]
        );
        assert_eq!(
            vilago_core::Tasks::open(&i.home)
                .unwrap()
                .rows()
                .unwrap()
                .len(),
            3,
            "the welcome's rows"
        );
    }

    /// **An invited person starts with their own three rows** (#1001, Yuki
    /// 2026-10-11): connect email and calendar, learn about ideas, add
    /// another agent, each with the flow its button opens. Pictures and live
    /// calls are the operator's keys to add, so those rows stay the
    /// operator's.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_invited_person_starts_with_email_ideas_and_another_agent() {
        let mut i = crate::hermetic::Install::new(
            "welcome-invited",
            &[("yuki", &["vw1"]), ("sam", &["vs1"])],
        )
        .await;
        i.answer_with(|_, _| {
            std::sync::Arc::new(crate::hermetic::Says::new("hi"))
                as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let sam = Joined {
            display: "Sam".into(),
            address: crate::hermetic::address("sam"),
            key: None,
        };
        welcome_owner(
            &i.home,
            i.agents_manager(),
            &i.st,
            &sam,
            &InstanceKey::new("sam", "vs1"),
        )
        .await
        .unwrap();
        let rows = vilago_core::Tasks::open(&i.home).unwrap().rows().unwrap();
        let mut titles: Vec<(String, Option<String>)> = rows
            .iter()
            .map(|r| (r.title.clone().unwrap_or_default(), r.opens.clone()))
            .collect();
        titles.sort();
        let opens = |t: &str, o: &str| (t.to_string(), Some(o.to_string()));
        assert_eq!(
            titles,
            [
                opens("add another agent", "new-agent"),
                opens("connect email and calendar", "setup-gmail"),
                opens("learn about ideas", "ideas"),
            ]
        );
        for r in &rows {
            assert_eq!(
                r.addressee,
                vilago_core::Party::Human {
                    human: vilago_core::HumanId("sam".into())
                },
                "Sam's to do: {r:?}"
            );
        }
    }

    /// **A Job from the Tasks app is the definition's role and persona, as
    /// written** (#804), quotes, backslashes and lines included, and reads
    /// back as the Job the agent page shows.
    #[test]
    fn a_job_is_written_as_the_definitions_role_and_persona() {
        let home = vilago_core::test_support::scratch("job-definition");
        let key = InstanceKey::new("yuki", "j3");
        let job = vilago_core::Job {
            title: "Rust \"core\" developer".into(),
            details: "Line one, with a \\ backslash.\n\nLine three \"\"\" quoted.".into(),
        };
        let path = write_job_definition(&home, &key, &job).unwrap();
        let d = vilago_core::Definition::load(path.parent().unwrap()).unwrap();
        assert_eq!(d.role.as_deref(), Some(job.title.as_str()));
        assert_eq!(d.persona.as_deref(), Some(job.details.as_str()));
        assert!(
            d.tools.is_none(),
            "no tools key: the grant every new agent has"
        );
    }

    /// The row set is what the install can do today (D5): on an install with
    /// neither pictures nor calls configured, three rows, each with a pointer
    /// the store will accept and a note.
    #[test]
    fn the_board_starts_with_the_three_things_that_are_built() {
        let rows = onboarding_rows(&vilago_core::test_support::scratch("rows-bare"), true);
        assert_eq!(rows.len(), 3, "{rows:?}");
        for (_, pointer, note) in &rows {
            assert!(!pointer.0.trim().is_empty());
            assert!(!note.trim().is_empty());
        }
    }

    /// **Pictures and calls are asked for in Setup, not config.toml**
    /// (#423, #805): no row sends anyone to a file nobody in the chat can
    /// edit, and each names a provider whose Setup flow does that job.
    #[test]
    fn the_board_asks_for_pictures_and_calls_in_setup() {
        let rows = onboarding_rows(&vilago_core::test_support::scratch("rows-cards"), true);
        for (_, pointer, note) in &rows {
            assert!(
                !pointer.0.contains("config.toml") && !note.contains("config.toml"),
                "a row sends the person to config.toml: {pointer:?} {note}"
            );
        }
        let kind = |display: &str| {
            vilago_core::keycards::PROVIDER_KINDS
                .iter()
                .find(|k| k.display == display)
                .unwrap_or_else(|| panic!("no card adds {display}"))
        };
        let row = |about: &str| {
            rows.iter()
                .find(|(_, p, _)| p.0 == about)
                .map(|(_, _, n)| n.clone())
                .unwrap_or_else(|| panic!("no row about {about}"))
        };
        let pictures = row("pictures");
        assert!(
            pictures.contains("Setup") && pictures.contains("OpenRouter"),
            "{pictures}"
        );
        assert!(kind("OpenRouter").makes_images);
        let calls = row("live calls");
        assert!(
            calls.contains("Setup") && calls.contains("OpenAI"),
            "{calls}"
        );
        assert!(kind("OpenAI").answers_calls);
        // **And pictures** (#2219): its key makes them, so the row says so.
        assert!(calls.contains("make pictures"), "{calls}");
        assert!(kind("OpenAI").makes_images);
    }

    /// **The board asks only for what the install can't already do** (#504),
    /// on the config `vilago setup` writes: an OpenRouter setup makes pictures
    /// with its own key, so no row asks for OpenRouter; a `[realtime]` that
    /// resolves drops the live-calls row. MEASURED on a Spawn droplet: the
    /// pictures row made its agent ask for OpenRouter instead of drawing.
    #[test]
    fn the_board_leaves_out_what_the_install_already_does() {
        let about = |rows: &[(vilago_core::Verb, vilago_core::Pointer, String)]| {
            rows.iter().map(|(_, p, _)| p.0.clone()).collect::<Vec<_>>()
        };
        let openrouter = vilago_core::test_support::scratch("rows-openrouter");
        crate::setup::write_openrouter_for_test(&openrouter);
        assert_eq!(
            about(&onboarding_rows(&openrouter, true)),
            vec!["live calls".to_string(), "chat".to_string()]
        );

        let calls = vilago_core::test_support::scratch("rows-realtime");
        std::fs::create_dir_all(calls.join("secrets")).unwrap();
        std::fs::write(calls.join("secrets/openai"), "sk-test\n").unwrap();
        std::fs::write(
            calls.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n\n\
             [realtime]\napi_key_file = \"secrets/openai\"\n",
        )
        .unwrap();
        assert_eq!(
            about(&onboarding_rows(&calls, true)),
            vec!["pictures".to_string(), "chat".to_string()]
        );
    }

    /// The first agent's hello is its own turn now (owner, 2026-09-19), so what
    /// the harness composes is the situation: who it is talking to, that the
    /// chat is theirs, and where the things to set up are.
    #[test]
    fn the_pairing_prompt_names_the_person_and_the_board() {
        let p = pairing_prompt("Yuki");
        assert!(p.contains("Yuki"), "{p}");
        assert!(p.contains("board"), "{p}");
        assert!(p.contains("two of you"), "{p}");
        assert!(!p.contains("j1"), "the name is the agent's own to say: {p}");
        assert!(
            p.contains("serial number") && p.contains("different name"),
            "it says both halves and offers a new name: {p}"
        );
    }

    /// A created agent is told what it was asked for, in the person's words, and
    /// who asked -- never a name, which the harness allocates later.
    #[test]
    fn the_created_prompt_says_why_and_by_whom() {
        let p = created_prompt("Sam", "j1", "help with Algebra II");
        assert!(p.contains("Sam"), "{p}");
        assert!(p.contains("j1"), "{p}");
        assert!(p.contains("help with Algebra II"), "{p}");
        let p = created_prompt("Sam", "j1", "");
        assert!(p.contains("did not say"), "{p}");
        assert!(
            p.contains("serial number") && p.contains("different name"),
            "{p}"
        );
    }

    /// **The home is private, on every command.** A home made by an older
    /// build, by `mkdir`, or under a permissive umask would otherwise stay
    /// readable, and dc-core's account databases inside it hold private
    /// OpenPGP keys.
    #[cfg(unix)]
    #[test]
    fn the_home_is_locked_down() {
        use std::os::unix::fs::PermissionsExt;
        let h = home();
        std::fs::set_permissions(&h, std::fs::Permissions::from_mode(0o755)).unwrap();
        lock_down_home(&h).unwrap();
        let mode = std::fs::metadata(&h).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "mode {mode:o}");
    }

    /// **The seeded file parses, and it changes no authority.** A persona and
    /// no `tools` key: the grant is `Everything`, exactly what this agent had
    /// before a definition existed, so seeding cannot widen or narrow what the
    /// first agent may call.
    #[test]
    fn the_seeded_persona_parses_and_grants_everything() {
        let h = home();
        let key = InstanceKey::new("yuki", "j1");
        seed_persona(&h, &key).unwrap();
        let def = vilago_core::Definition::load(&instance_dir(&h, &key)).unwrap();
        let p = def.persona_text().expect("a persona");
        assert!(p.contains("real work"), "{p}");
        assert_eq!(def.grant(), vilago_core::Grant::Everything);
    }

    /// **An operator's definition is theirs.** Seeding again must not rewrite
    /// it; a file that will not parse is the boot check's to refuse, not this
    /// function's to overwrite.
    #[test]
    fn an_operators_definition_is_left_alone() {
        let h = home();
        let key = InstanceKey::new("yuki", "j1");
        let dir = instance_dir(&h, &key);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(vilago_core::Definition::path(&dir), "persona = \"mine\"\n").unwrap();
        seed_persona(&h, &key).unwrap();
        let def = vilago_core::Definition::load(&dir).unwrap();
        assert_eq!(def.persona_text(), Some("mine"));
    }

    /// **Rendered where the design says**: after the identity line and before
    /// the harness's own rules, so the persona can say what the agent is for
    /// without reading as an amendment to rules it cannot amend.
    #[test]
    fn the_first_agent_renders_its_persona_above_the_rules() {
        let h = home();
        let mut reg = vilago_core::Humans::default();
        let who = reg.add_human("yuki", "Yuki", "yuki@x");
        reg.add_instance(&who, "j1", 1, "j1@x");
        let inst = reg.instances.first().unwrap().clone();
        seed_persona(&h, &inst.key()).unwrap();
        let p = system_prompt(&who_for(&h, &inst, &reg, &Default::default(), None, None));
        let persona = p
            .find("You work for the person you belong to")
            .unwrap_or_else(|| panic!("the persona did not render:\n{p}"));
        let rules = p
            .find("Identity is settled before you see it")
            .expect("the harness rules");
        assert!(persona < rules, "the persona must precede the rules:\n{p}");
    }

    /// **A written definition has a persona and no `tools` key**, so the
    /// grant is what an agent with no definition had.
    #[test]
    fn a_written_definition_is_the_persona_and_grants_everything() {
        let h = home();
        let key = InstanceKey::new("yuki", "j2");
        let p = vilago_core::Persona {
            preamble: "You are a sleep coach for Sam".into(),
            wants: vec!["be blunt".into()],
        };
        let text = p.assemble().unwrap();
        write_definition(&h, &key, &text, "test").unwrap();
        let def = vilago_core::Definition::load(&instance_dir(&h, &key)).unwrap();
        assert!(def.persona_text().unwrap().contains("sleep coach"));
        assert!(def.retired_keys().is_empty(), "nothing retired is written");
        assert_eq!(def.grant(), vilago_core::Grant::Everything);
    }

    /// **No "Scope" paragraph is rendered, even for a file that still sets
    /// `liability`** (removed, owner 2026-09-24). The persona is what reaches
    /// the prompt, and only that.
    #[test]
    fn a_retired_liability_key_adds_nothing_to_the_prompt() {
        let h = home();
        let mut reg = vilago_core::Humans::default();
        let who = reg.add_human("yuki", "Yuki", "yuki@x");
        reg.add_instance(&who, "j2", 1, "j2@x");
        let inst = reg.instances.first().unwrap().clone();
        let dir = instance_dir(&h, &inst.key());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            vilago_core::Definition::path(&dir),
            "persona = \"You are a sleep coach for Sam\"\nliability = \"medical\"\n",
        )
        .unwrap();
        let p = system_prompt(&who_for(&h, &inst, &reg, &Default::default(), None, None));
        assert!(p.contains("sleep coach"), "the persona still renders:\n{p}");
        assert!(!p.contains("## Scope"), "no frame:\n{p}");
        assert!(!p.contains("licensed clinician"), "no frame text:\n{p}");
    }
}

/// **An account somebody already has is never handed to somebody else.**
#[cfg(test)]
mod which_accounts_are_spare {
    use super::*;

    fn with(instances: &[u32], pending: &[u32]) -> (std::path::PathBuf, State) {
        let home = vilago_core::test_support::scratch("spare");
        crate::state::waiting_only(&home, pending).unwrap();
        let mut st = State::default();
        let h = st.registry.add_human("yuki", "Yuki", "yuki@x.example");
        for (i, a) in instances.iter().enumerate() {
            st.registry.add_instance(&h, &format!("j{}", i + 1), *a, "");
        }
        (home, st)
    }

    /// **The bug this was written for.** On a pitched install `accounts/` holds
    /// the operator's agents, and `admit` asks `mint_agents` for one more.
    /// Reuse-by-position handed back position 0 -- the operator's first agent
    /// -- which `admit` then pushed onto `pending_accounts` and minted a
    /// securejoin invite for. Whoever scanned it would have been given the
    /// operator's own agent, with its timeline and its memory.
    ///
    /// Found by building the live two-human rig, which could not admit a second
    /// person without hitting it.
    #[test]
    fn admitting_somebody_never_reuses_an_agent_that_is_already_in_use() {
        let (home, st) = with(&[10, 11], &[]);
        assert_eq!(
            adoptable(&[10, 11], &spoken_for(&home, &st)),
            Vec::<u32>::new()
        );
    }

    /// An account minted for somebody who has not scanned yet is as spoken for
    /// as one they are using -- otherwise admitting two people in a row gives
    /// them the same account.
    #[test]
    fn an_account_awaiting_a_scan_is_not_spare_either() {
        let (home, st) = with(&[10], &[11]);
        assert_eq!(
            adoptable(&[10, 11], &spoken_for(&home, &st)),
            Vec::<u32>::new()
        );
    }

    /// And the other half, or it would pass by refusing everything: reuse by
    /// position is what makes `pitch` re-runnable, and an account in the
    /// directory that nobody has is exactly what it should adopt.
    #[test]
    fn an_account_nobody_has_is_still_adopted() {
        let (home, st) = with(&[10], &[]);
        assert_eq!(
            adoptable(&[10, 11, 12], &spoken_for(&home, &st)),
            vec![11, 12]
        );
        assert_eq!(adoptable(&[10, 11], &[]), vec![10, 11]);
    }
}

/// **An event names the chat it changed, and only that chat is looked at**
/// (#360).
#[cfg(test)]
mod what_an_event_rechecks {
    use super::*;
    use deltachat::message::MsgId;

    #[test]
    fn the_chat_an_event_names_is_the_one_rechecked() {
        let chat = ChatId::new(42);
        assert_eq!(
            recheck_for(&EventType::ChatModified(chat)),
            Recheck::One(chat)
        );
        assert_eq!(
            recheck_for(&EventType::MsgsChanged {
                chat_id: chat,
                msg_id: MsgId::new(7)
            }),
            Recheck::One(chat),
            "every message sent emits this, naming its chat"
        );
    }

    #[test]
    fn an_event_that_names_no_chat_rechecks_every_one() {
        assert_eq!(
            recheck_for(&EventType::MsgsChanged {
                chat_id: ChatId::new(0),
                msg_id: MsgId::new(0)
            }),
            Recheck::All,
            "0 is dc-core's word for several chats changed"
        );
    }

    #[test]
    fn a_special_chat_or_another_event_rechecks_nothing() {
        assert_eq!(
            recheck_for(&EventType::MsgsChanged {
                chat_id: ChatId::new(3),
                msg_id: MsgId::new(1)
            }),
            Recheck::Nothing,
            "the trash is never a contact request"
        );
        assert_eq!(
            recheck_for(&EventType::IncomingMsg {
                chat_id: ChatId::new(42),
                msg_id: MsgId::new(1)
            }),
            Recheck::Nothing
        );
    }
}

/// **An envoy's definition names its tools** (#971 PR 3a, the review's I3):
/// what an older build still enforces after a rollback, beside its Job.
#[cfg(test)]
mod envoy_definition {
    #[test]
    fn an_envoys_definition_names_its_tools() {
        let home = vilago_core::test_support::scratch("envoy-definition");
        // Not its notes tools (3c's review, M3): an older build has no
        // per-chat notes, and would let them reach the room's folder.
        let want: Vec<String> = vilago_tools::ENVOY_ALLOWS
            .iter()
            .filter(|t| !vilago_tools::ENVOY_NOTES_TOOLS.contains(t))
            .map(|s| s.to_string())
            .collect();
        assert!(!want.iter().any(|t| t == "write_file"));
        let key = vilago_core::InstanceKey::new("yuki", "e1");
        super::write_job_definition(
            &home,
            &key,
            &vilago_core::Job {
                title: "Door".into(),
                details: "Greets visitors.".into(),
            },
        )
        .unwrap();
        super::grant_envoy_tools(&home, &key).unwrap();
        let d = vilago_core::Definition::load(&crate::state::instance_dir(&home, &key)).unwrap();
        assert_eq!(d.tools, Some(want.clone()));
        assert_eq!(
            d.persona_text(),
            Some("Greets visitors."),
            "its Job is kept"
        );
        // And for one with no definition yet.
        let bare = vilago_core::InstanceKey::new("yuki", "e2");
        super::grant_envoy_tools(&home, &bare).unwrap();
        let d = vilago_core::Definition::load(&crate::state::instance_dir(&home, &bare)).unwrap();
        assert_eq!(d.tools, Some(want));
    }

    /// **An envoy's grant is its kind's** (#971 PR 3c; deploy's review of
    /// #1128, M2): a definition written before 3c names fewer tools, and the
    /// envoy still has its notes'. An agent's is its definition's.
    #[test]
    fn an_envoys_grant_is_its_kinds() {
        let home = vilago_core::test_support::scratch("envoy-grant");
        let key = vilago_core::InstanceKey::new("yuki", "e1");
        let dir = crate::state::instance_dir(&home, &key);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            vilago_core::Definition::path(&dir),
            "tools = [\"my_tasks\"]\n",
        )
        .unwrap();
        // Narrowed by its definition, as an operator wrote it, and with its
        // notes tools whatever that says (deploy's review of #1134, M7).
        let narrowed: Vec<String> = vilago_tools::ENVOY_ALLOWS
            .iter()
            .filter(|t| **t == "my_tasks" || vilago_tools::ENVOY_NOTES_TOOLS.contains(t))
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            crate::state::grant_of(&home, &key, true),
            vilago_core::Grant::Only(narrowed)
        );
        assert_eq!(
            crate::state::grant_of(&home, &key, false),
            vilago_core::Grant::Only(vec!["my_tasks".into()])
        );
        // With no tools named, its kind's whole list.
        let bare = vilago_core::InstanceKey::new("yuki", "e3");
        let all: Vec<String> = vilago_tools::ENVOY_ALLOWS
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            crate::state::grant_of(&home, &bare, true),
            vilago_core::Grant::Only(all)
        );
    }

    /// **A definition it can't read is never replaced** (deploy's review of
    /// #1128, M4): the grant is added to what is there, or nothing is written.
    #[test]
    fn an_unreadable_definition_is_not_replaced() {
        let home = vilago_core::test_support::scratch("envoy-unreadable");
        let key = vilago_core::InstanceKey::new("yuki", "e2");
        let dir = crate::state::instance_dir(&home, &key);
        std::fs::create_dir_all(&dir).unwrap();
        let path = vilago_core::Definition::path(&dir);
        let bytes = b"persona = \"\xff\"\n";
        std::fs::write(&path, bytes).unwrap();
        assert!(super::grant_envoy_tools(&home, &key).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}
