use crate::accounts::AccountMap;
use crate::cli::pick_room;
use crate::cli::speaking_as;
use crate::dc::Accounts;
use crate::dc::ChatId;
use crate::dc::ContactId;
use crate::dc::Context;
use crate::dc::Message;
use crate::onboarding::addr;
use crate::onboarding::display_of;
use crate::prompt::who_for;
use crate::reviews::owner_of;
use crate::state::State;
use crate::turn_types::Phase;
use crate::turn_types::ThisChat;
use crate::turn_types::Who;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use vilago_core::ConvId;
use vilago_core::InstanceKey;
use vilago_home::here::Here;

/// **The group whose lane `lane` is**, or `None` for a one-to-one's: a
/// group's lane is its grpid, and a one-to-one's says `d:` ([`lane_key_for`]).
pub(crate) fn group_of_lane(lane: &str) -> Option<ConvId> {
    if lane.starts_with("d:") {
        return None;
    }
    ConvId::from_grpid(lane)
}

/// The key a conversation's walks serialise on.
///
/// A group is keyed by its `grpid`; a 1:1 by `d:{account}:{chat_id}` — **not by
/// its `ConvId`**, which is the address pair. The two expressions are not the
/// same, and a fired job that keyed on the `ConvId` would take a different lane
/// from the messages it must serialise with: two walks in one room, racing on
/// the ring pointer and the timeline. One function for both paths so they
/// cannot drift.
pub(crate) fn lane_key_for(grpid: &str, account: u32, chat_id: ChatId) -> String {
    if grpid.is_empty() {
        format!("d:{}:{}", account, chat_id.to_u32())
    } else {
        grpid.to_string()
    }
}

/// The other party in a direct conversation, **or `None` when this account is
/// not one of the pair at all.**
///
/// `ConvId::direct` sorts the pair, so which of the two we are is not knowable
/// from the string alone. **The `None` arm is not decoration.** `reach_conv` is
/// called by `schedule_fire_account` for accounts that may not be in the pair,
/// and without this branch an account that matches neither silently takes `lo`
/// as the peer — which, for an agent sharing a group with the other agent, is
/// its own private 1:1 with them. A job bound to one agent's chat would fire
/// into another's.
pub(crate) fn direct_peer<'a>(conv: &'a ConvId, me: &str) -> Option<&'a str> {
    let (lo, hi) = conv.pair()?;
    if me.eq_ignore_ascii_case(lo) {
        Some(hi)
    } else if me.eq_ignore_ascii_case(hi) {
        Some(lo)
    } else {
        None
    }
}

/// **The conversation a one-to-one is, named from its contact** (#655):
/// `ConvId::direct(this account, the contact's address)` when the contact's
/// key is a registered person's, or the contact is one of this install's
/// agents. `None` for any other key -- a stranger, or another key carrying a
/// person's address -- whose chat is then not accepted, recorded or answered,
/// and only logged (Yuki, 2026-10-01).
///
/// The address in the id is the contact's, as before, so the id is the one
/// stores already hold. Naming it only from a key the install knows is what
/// keeps another key's chat out of a person's one-to-one: dc-core keeps one
/// contact per key, and both contacts carry the same address.
///
/// **The one place a one-to-one is named from a sender**: message receipt,
/// calls, app updates and the conversation list call it, and
/// `general_tests` pins that. This install's agents are recognised by the key
/// their own accounts sign with (D7).
pub(crate) async fn direct_conv(
    ctx: &Context,
    registry: &vilago_core::Humans,
    contact: &crate::dc::Contact,
) -> Result<Option<ConvId>> {
    let addr = contact.get_addr();
    if addr.is_empty() {
        return Ok(None);
    }
    let key = contact.fingerprint().map(|f| f.hex());
    let known = registry.human_by_key(key.as_deref()).is_some()
        || registry.instance_by_key(key.as_deref()).is_some();
    if !known {
        return Ok(None);
    }
    Ok(Some(ConvId::direct(&addr_of(ctx).await?, addr)))
}

/// This account's own address, as `direct_conv` puts it in the id.
async fn addr_of(ctx: &Context) -> Result<String> {
    crate::onboarding::addr(ctx).await
}

/// **This account's own key** (#655): the fingerprint of its public key, as
/// a contact holding that key would show it. `None` when it cannot be read.
/// dc-core's own `self_fingerprint` is crate-private.
pub(crate) async fn own_key(ctx: &Context) -> Option<String> {
    use crate::dc::DcKey;
    let me = crate::dc::Contact::get_by_id(ctx, ContactId::SELF)
        .await
        .ok()?;
    let key = me.public_key(ctx).await.ok().flatten()?;
    Some(key.dc_fingerprint().hex())
}

/// **A person's contact on `ctx`, found by their key** (#655, D4): the
/// key-contact carrying one of their addresses that holds one of the keys
/// recorded for them. `None` when this account holds none, and then nothing
/// is sent to them from here: no address picks a contact instead.
///
/// This replaces dc-core's `lookup_id_by_addr`, which returns whichever
/// contact carrying the address has the newest Date header -- and another key
/// carrying a person's address can be that one. Looking only at the
/// registry's addresses is enough: dc-core moves a contact's address only on
/// a message from it, and `follow_the_sender` records the move from that same
/// message, before anything is sent.
pub(crate) async fn person_contact(
    ctx: &Context,
    registry: &vilago_core::Humans,
    person: &vilago_core::HumanId,
) -> Option<ContactId> {
    let human = registry.humans.iter().find(|h| &h.id == person)?;
    for addr in &human.addresses {
        let addr = addr.trim();
        for id in crate::dc::Contact::get_all(ctx, 0, Some(addr))
            .await
            .unwrap_or_default()
        {
            let Ok(c) = crate::dc::Contact::get_by_id(ctx, id).await else {
                continue;
            };
            let fp = c.fingerprint().map(|f| f.hex());
            if c.get_addr().eq_ignore_ascii_case(addr)
                && registry
                    .human_by_key(fp.as_deref())
                    .is_some_and(|h| &h.id == person)
            {
                return Some(id);
            }
        }
    }
    None
}

/// **One of this install's agents as a contact on `ctx`, found by the key
/// its own account signs with** (#655, D7), as [`person_contact`] finds a
/// person: never whichever contact carries its address. `None` when the
/// instance has no key recorded yet, or `ctx` holds no contact with it.
pub(crate) async fn agent_contact(
    ctx: &Context,
    inst: &vilago_core::Instance,
) -> Option<ContactId> {
    let key = inst.key.as_deref()?;
    let addr = inst.address.trim();
    for id in crate::dc::Contact::get_all(ctx, 0, Some(addr))
        .await
        .unwrap_or_default()
    {
        let Ok(c) = crate::dc::Contact::get_by_id(ctx, id).await else {
            continue;
        };
        if c.get_addr().eq_ignore_ascii_case(addr)
            && c.fingerprint()
                .is_some_and(|f| f.hex().eq_ignore_ascii_case(key))
        {
            return Some(id);
        }
    }
    None
}

/// **Every key carried by a key-contact with exactly this address** on
/// `ctx` (#655). `Contact::get_all` lists the key-contacts whose address or
/// name is `LIKE` the query, and `_` is a wildcard there, so each is checked
/// for the address itself. dc-core keeps one contact per fingerprint, and
/// another key carrying the same address is a second contact, listed here.
pub(crate) async fn keys_at(ctx: &Context, addr: &str) -> Vec<String> {
    let addr = addr.trim();
    let mut out = Vec::new();
    for id in crate::dc::Contact::get_all(ctx, 0, Some(addr))
        .await
        .unwrap_or_default()
    {
        let Ok(c) = crate::dc::Contact::get_by_id(ctx, id).await else {
            continue;
        };
        if !c.get_addr().eq_ignore_ascii_case(addr) {
            continue;
        }
        if let Some(fp) = c.fingerprint().map(|f| f.hex()) {
            if !out.contains(&fp) {
                out.push(fp);
            }
        }
    }
    out
}

/// **Whether person `human` is in `conv`'s chat**, as the account `ctx`
/// sees it (#576): one of its members holds one of their keys (#655). A
/// member carrying one of their addresses under another key is not them.
/// `false` when the chat cannot be reached.
pub(crate) async fn person_is_in(
    ctx: &Context,
    registry: &vilago_core::Humans,
    conv: &ConvId,
    human: &vilago_core::HumanId,
) -> bool {
    let Ok(Some(chat)) = reach_conv(ctx, registry, conv).await else {
        return false;
    };
    let members = crate::dc::members(ctx, chat).await.unwrap_or_default();
    person_among(ctx, registry, &members, human).await
}

/// **Whether person `human` is in group `conv`, as an account still in it
/// sees it** (#1022 PR 3 review): `None` when this account does not reach
/// the chat, or has left it -- its copy's members stopped changing then.
/// Any member's copy has the same members, so the person need have no agent
/// there.
pub(crate) async fn person_in_group(
    ctx: &Context,
    registry: &vilago_core::Humans,
    conv: &ConvId,
    human: &vilago_core::HumanId,
) -> Option<bool> {
    Some(people_in_group(ctx, registry, conv).await?.contains(human))
}

/// **Who is in group `conv`, as an account still in it sees it**: each
/// person one of its members holds a key of (#655). [`person_in_group`] for
/// every person at once (the board speed PR), and `None` as it is.
pub(crate) async fn people_in_group(
    ctx: &Context,
    registry: &vilago_core::Humans,
    conv: &ConvId,
) -> Option<std::collections::BTreeSet<vilago_core::HumanId>> {
    let Ok(Some(chat)) = reach_conv(ctx, registry, conv).await else {
        return None;
    };
    let members = crate::dc::members(ctx, chat).await.ok()?;
    if !members.contains(&ContactId::SELF) {
        return None;
    }
    let mut there = std::collections::BTreeSet::new();
    for &c in &members {
        if c == ContactId::SELF {
            continue;
        }
        let Ok(contact) = crate::dc::Contact::get_by_id(ctx, c).await else {
            continue;
        };
        let fp = contact.fingerprint().map(|f| f.hex());
        if let Some(h) = registry.human_by_key(fp.as_deref()) {
            there.insert(h.id.clone());
        }
    }
    Some(there)
}

/// Whether one of `members` holds one of person `human`'s keys (#655).
async fn person_among(
    ctx: &Context,
    registry: &vilago_core::Humans,
    members: &[ContactId],
    human: &vilago_core::HumanId,
) -> bool {
    for &c in members {
        if c == ContactId::SELF {
            continue;
        }
        let Ok(contact) = crate::dc::Contact::get_by_id(ctx, c).await else {
            continue;
        };
        let fp = contact.fingerprint().map(|f| f.hex());
        if registry
            .human_by_key(fp.as_deref())
            .is_some_and(|h| &h.id == human)
        {
            return true;
        }
    }
    false
}

/// The chat one `ConvId` names on this account, group or one-to-one.
///
/// **`find_by_grpid` answers only half of it.** A group's `ConvId` IS its
/// grpid, but a 1:1 has none -- dc-core gives a grpid only to encrypted groups
/// -- so a direct `ConvId` is `d:lo|hi` and the grpid walk never matches it.
/// Every caller that could meet either needs this one.
pub(crate) async fn reach_conv(
    ctx: &Context,
    registry: &vilago_core::Humans,
    conv: &ConvId,
) -> Result<Option<ChatId>> {
    // **Three-way, not two.** A string that is not a pair at all -- a group, or
    // a malformed `d:` with no `|` -- takes the grpid walk, exactly as it did
    // before `is_direct` existed. Answering `None` for the malformed case would
    // make the conversation unreachable: `member_of` would drop it, `may_see`
    // would deny rows originating there, and `reach_room` would divert to the
    // agent's seat.
    if conv.pair().is_none() {
        return find_by_grpid(ctx, &conv.0).await;
    }
    let me = addr(ctx).await?;
    let Some(them) = direct_peer(conv, &me) else {
        // A pair this account is not in. Answering `None` lets the caller move
        // to the next instance rather than resolving a chat that is not the one
        // asked for.
        return Ok(None);
    };
    // **A person, by their key** (#655, D4). A one-to-one is named by the
    // addresses it was made with, and a person's address can move while their
    // key stays (Yuki on base, 2026-09-29): the id may hold an old address, and
    // the contact holding their key is found by any address they have had
    // (`person_contact`). Never by an address alone: another key carrying it
    // would be found instead, and whatever was meant for the person -- a card,
    // a question, a wake -- would go to it.
    let contact = if let Some(h) = registry.person_by_recorded_address(them) {
        person_contact(ctx, registry, &h.id).await
    } else if let Some(i) = registry.instance_by_recorded_address(them) {
        // One of this install's agents, by the key its account signs with
        // (D7).
        agent_contact(ctx, i).await
    } else {
        // Nobody this install knows: no one-to-one is named for them (#655,
        // D3), so this is an id recorded before that, and it reaches nothing.
        None
    };
    match contact {
        Some(c) => ChatId::lookup_by_contact(ctx, c).await,
        None => Ok(None),
    }
}

/// Whether this account is still IN that chat, which is not the same as having
/// it.
///
/// **Two branches, because dc-core answers differently for the two chat
/// types.** `is_contact_in_chat(.., SELF)` is the group answer and is FALSE for
/// every 1:1: dc-core does not put SELF in a single chat and says so twice --
/// "Single chats do not include SELF. Group chats do" (`chat.rs`
/// `get_chat_contacts`), and `is_contact_in_chat`'s own note that SELF "is not
/// added to single chats". Asking it alone would make an agent a stranger to
/// its own conversation with its owner, which is the most ordinary origin
/// there is.
///
/// A single chat holds SELF and one contact and has no remove path, so having
/// it and being in it are the same statement.
pub(crate) async fn still_in(ctx: &Context, chat: ChatId) -> Result<bool> {
    let c = crate::dc::chat(ctx, chat).await?;
    if c.get_type() == crate::dc::Chattype::Single {
        return Ok(true);
    }
    crate::dc::is_in_chat(ctx, chat, crate::dc::ContactId::SELF).await
}

/// **Who is in a room, from one reading of its members** (#350): our agents
/// there, its people, and who heard what was said. Every question a turn asks
/// about who is here is answered from one `members_of_chat` round trip, so the
/// answers cannot disagree: a ring from one reading and an audience from
/// another would be two answers to "who is here".
///
/// `None` from [`presence`] is *not known*, for every part together, because
/// they come from one list. **Any member this account cannot resolve makes the
/// whole answer `None`** (see [`members_of_chat`]): skipping it would return a
/// SHORTER room, indistinguishable from a smaller one. `introduce` is the
/// realistic trigger -- an agent whose copy of a group has not finished
/// syncing. An unknown audience is what [`Provenance::audience_resolved`]
/// marks, and under ADR 0001 §4 a record missing people reads as more
/// restricted, not less.
#[derive(Clone, Debug)]
pub(crate) struct Presence {
    /// Every member but the account that read the room, by address (a
    /// stranger with a key by that key, [`audience_among`]), lowercased and
    /// sorted. Read through [`Presence::audience_for`].
    heard_by: Vec<String>,
    /// The reading agent's own address, from the registry.
    reader: String,
    /// Our agents here **whose own person is here too**, including the one
    /// that read it, ordered stably: the ring. See [`ring_among`].
    pub(crate) agents: Vec<vilago_core::Instance>,
    /// The people here the registry knows, which is what #123 reads. See
    /// [`humans_among`].
    pub(crate) humans: Vec<vilago_core::HumanId>,
    /// Everybody here as the crossing rule counts them, strangers included
    /// (#296) -- see [`people_of`]. **Not the same set as `humans`**, and on
    /// purpose: an unadmitted friend is nobody to #123 and somebody to the
    /// crossing rule, which must not show them a one-to-one.
    pub(crate) people: vilago_core::crossing::People,
    /// **Everybody here the install doesn't know** (#971 §1): while anyone
    /// is, nobody speaks here. See [`crate::floor::unidentified`].
    pub(crate) unidentified: Vec<Member>,
}

impl Presence {
    /// One reading of `members`, by `me`, the agent whose account read them.
    pub(crate) fn of(
        members: &[Member],
        registry: &vilago_core::Humans,
        me: &vilago_core::Instance,
        group: Option<&str>,
    ) -> Presence {
        Presence {
            heard_by: audience_among(members, registry),
            reader: me.address.clone(),
            agents: ring_among(members, registry, me),
            humans: humans_among(members, registry),
            people: people_of(members, registry),
            unidentified: crate::floor::unidentified(members, registry, group)
                .into_iter()
                .cloned()
                .collect(),
        }
    }

    /// **Everyone else in the room, by address (a stranger with a key by that
    /// key), from where `inst` sits** --
    /// the audience a memory written during its turn is labelled with
    /// (ADR 0001 §8).
    ///
    /// **From where `inst` sits, not the reader.** The walk reads the room
    /// once, from the observing agent's account, and hands turns to other
    /// agents; the observer's list names the answerer and leaves out the
    /// observer. Until #350 that list was every answerer's audience, so a
    /// memory an answerer wrote was labelled as heard by itself and not by the
    /// agent that was plainly in the room.
    ///
    /// SELF is dropped however the room was reached: dc-core includes SELF in
    /// a group's contacts and omits it in a one-to-one (`chat.rs:3546`), and
    /// whose memory it is, is already the file it lives in.
    pub(crate) fn audience_for(&self, inst: &vilago_core::Instance) -> Vec<String> {
        let me = inst.address.trim().to_lowercase();
        normalise_audience(
            self.heard_by
                .iter()
                .cloned()
                .chain(std::iter::once(self.reader.clone()))
                .filter(|a| a.trim().to_lowercase() != me),
        )
    }

    /// Whether `human` may have an agent here -- [`person_is_here`].
    pub(crate) fn admits(&self, human: &vilago_core::HumanId) -> bool {
        person_is_here(&self.humans, human)
    }
}

/// Who is in the room `conv`, as `me`'s own account reads it, or `None` when
/// it cannot be read.
/// **The chat a turn is in, for its prompt** (#401): a one-to-one and with
/// whom, from the reading of who is here the turn already has, or a group and
/// the name dc-core holds for it. `None` when a group's name cannot be read,
/// which leaves the prompt's general line rather than a wrong one.
pub(crate) async fn this_chat(
    ctx: &Context,
    conv: &ConvId,
    registry: &vilago_core::Humans,
    inst: &vilago_core::Instance,
    view: &Presence,
) -> Option<ThisChat> {
    let names = |humans: &[vilago_core::HumanId]| -> Vec<String> {
        humans.iter().map(|h| owner_of(registry, h)).collect()
    };
    if conv.is_direct() {
        let theirs = view.humans.contains(&inst.human);
        let with = names(&view.humans)
            .into_iter()
            .next()
            .unwrap_or_else(|| "somebody nobody here has introduced".to_string());
        return Some(ThisChat::OneToOne { with, theirs });
    }
    let chat_id = reach_conv(ctx, registry, conv).await.ok().flatten()?;
    let name = crate::dc::chat(ctx, chat_id)
        .await
        .ok()?
        .get_name()
        .to_string();
    Some(ThisChat::Group {
        name,
        people: names(&view.humans),
    })
}

pub(crate) async fn presence(
    ctx: &Context,
    conv: &ConvId,
    registry: &vilago_core::Humans,
    me: &vilago_core::Instance,
) -> Option<Presence> {
    let chat_id = reach_conv(ctx, registry, conv).await.ok().flatten()?;
    let members = members_of_chat(ctx, chat_id).await?;
    let mut p = Presence::of(&members, registry, me, conv.group());
    // **An envoy takes no turn in a group it isn't for** (#971 dedicated
    // envoys): the ring is its third site, beside ingestion and its sends.
    if !conv.is_direct() {
        match crate::floor::home_of(ctx) {
            Some(home) => p.agents.retain(|a| {
                // **An agent that watches this group takes no turn in it**
                // (#1987): the ring is its second site, beside ingestion and
                // its sends, and all three read `observing::watching`.
                !crate::observing::watching_instance(&home, a, &conv.0)
                    // **Nor one its person paused** (#2214): left out of the
                    // ring, so nobody else is told to wait for its answer.
                    && !crate::paused::is_paused_in(&home, registry, &a.key())
                    && crate::envoy_group::takes_turns_here(
                        &home, registry, a, me, &conv.0, &members,
                    )
            }),
            // **Its home not found, no envoy is offered one** (deploy's
            // review of #1160): its group can't be read.
            None => p.agents.retain(|a| !registry.is_envoy(&a.key())),
        }
    }
    Some(p)
}

/// **ADR 0001 §5, #123: an agent may not be in a room its own person is not
/// in.** `humans` is the people a room holds, from [`humans_among`], by key.
///
/// The one rule, read by ingestion (`its_human_is_here`), the ring
/// ([`ring_among`]) and `take_turn_bounded`. **With any number of people**
/// (#655, Yuki 2026-10-01): it used to be true for every room on an install
/// with fewer than two people, which let a stranger's one-to-one, and another
/// key carrying the person's address, take turns there.
pub(crate) fn person_is_here(
    humans: &[vilago_core::HumanId],
    human: &vilago_core::HumanId,
) -> bool {
    humans.contains(human)
}

/// **What a turn knows about the room it is in** (#349), read by
/// [`InRoom::read`] or [`InRoom::from_view`] and built no other way.
///
/// [`Turn`] holds one, so a turn cannot be built with any of these left at a
/// hand-written default. Two such defaults shipped: work turns carried an
/// empty audience until `61e2a48` (#116), and the first message and the
/// introduction -- answer turns, whose tools include `search_room` -- were
/// handed no other conversations and no one here.
#[derive(Clone)]
pub(crate) struct InRoom {
    /// Who this agent is, and the colleagues it is told about: its own person's
    /// agents and every agent in the room.
    pub(crate) who: Who,
    /// **The visitor this turn answers** (#971 PR 4b): set by the walk for
    /// their message, the rows step after it, and the work and next steps of
    /// a row they asked for; `None` everywhere else.
    pub(crate) asked_by: Option<vilago_core::AskedBy>,
    /// Everyone else in the room, by address (a stranger with a key by that
    /// key), from where this agent sits --
    /// see [`Presence::audience_for`]. `None` when the room could not be read.
    pub(crate) audience: Option<Vec<String>>,
    /// **Who is in the room**, from the one reading this turn's room came
    /// from (#350). `None` when it could not be read.
    pub(crate) presence: Option<Presence>,
    /// Who exists. The task tools resolve an addressee through this, which is
    /// how work reaches an agent that is not in this room.
    pub(crate) humans: vilago_core::Humans,
    /// Which conversations this agent is in -- see [`ToolCtx::member_of`].
    /// Resolved before the turn because dc-core is reachable here and not from
    /// the tools.
    pub(crate) member_of: std::collections::BTreeSet<ConvId>,
    /// **Why this envoy takes no turn here**, or `None` (#971 dedicated
    /// envoys; deploy's review of #1160, I4): read where its own account
    /// settled the room, and refused by `turn::take_turn_bounded`.
    pub(crate) envoy_refused: Option<String>,
    /// **The envoys given no work here** (I3), for its tools.
    pub(crate) envoys_kept_out: std::collections::BTreeSet<vilago_core::InstanceKey>,
    /// **The agent's other conversations, and whether each may be read from
    /// this one** (#296) -- see [`vilago_tools::ToolCtx::others`]. Read only
    /// for a phase that uses them ([`Phase::reads_other_rooms`]); empty for
    /// the rest.
    pub(crate) others: Vec<vilago_tools::OtherConv>,
    /// **Who is in this conversation, as the crossing rule counts them** (#299)
    /// -- see [`vilago_tools::ToolCtx::here`]. Read with `others`, and `None`
    /// wherever they are not: the memory paste and a non-owner's `recall` then
    /// show nothing, because nothing can be shown to cross.
    pub(crate) here: Option<vilago_core::crossing::People>,
    /// Whether `others` and `here` have been read. Private, which is also what
    /// keeps a struct literal outside this module from building one.
    other_rooms_read: bool,
    /// **The account this room was read on, when it opened the share
    /// folder** (#1644; j2 on #1813): what `take_turn_bounded` reads the
    /// group's members on again as the turn takes the folder, since the walk
    /// reads a room once for its triage and answer both.
    pub(crate) share_reader: Option<crate::dc::Context>,
    /// **The person's rows as their seat card has them** (#2080; j2 on
    /// #2096), for `person_tasks {tag}` -- see
    /// [`vilago_tools::ToolCtx::seat_rows`]. Only in an agent's one-to-one
    /// with its person, and asked of dc-core when the tool asks.
    pub(crate) seat_rows: Option<vilago_tools::SeatRowsFn>,
    /// **An OpenPGP signature checked against the keys this install's
    /// agents know from their chats** (#2112 PR D), for `verify_signature`:
    /// read from dc-core when the tool asks. `None` outside a runtime.
    pub(crate) check_openpgp: Option<vilago_tools::OpenPgpCheckFn>,
}

impl InRoom {
    /// Read the room `conv` from `inst`'s own account: who is in it, and which
    /// conversations the agent is in. The other rooms are not read here; see
    /// [`InRoom::for_phase`].
    pub(crate) async fn read(at: Here<'_>, inst: &vilago_core::Instance, conv: &ConvId) -> InRoom {
        let (home, accounts, st) = (at.home(), at.accounts(), at.state());
        let view = match accounts.get(&inst.account) {
            Some(ctx) => presence(ctx, conv, &st.registry, inst).await,
            None => None,
        };
        Self::from_view(home, accounts, &st.registry, inst, conv, view.as_ref()).await
    }

    /// The same, from a [`Presence`] the caller has already read. The walk
    /// reads the room once for the whole round, so its ring and each turn's
    /// audience come from one reading.
    pub(crate) async fn from_view(
        home: &Path,
        accounts: &AccountMap,
        registry: &vilago_core::Humans,
        inst: &vilago_core::Instance,
        conv: &ConvId,
        view: Option<&Presence>,
    ) -> InRoom {
        // **Names as this agent's own Delta Chat has them** (#983), read
        // once for the whole turn: its prompt, its transcript and its tools.
        let named = match accounts.get(&inst.account) {
            Some(ctx) => crate::names::named_on(ctx, registry).await,
            None => registry.clone(),
        };
        let seat_rows = registry
            .is_own_one_to_one(conv, &inst.key())
            .then(|| crate::board::seat_rows_hook(home, accounts, registry, conv))
            .flatten();
        let check_openpgp = crate::pgp_check::hook(accounts, registry, &inst.human);
        let registry = &named;
        let member_of = match accounts.get(&inst.account) {
            Some(ctx) => conversations_on(home, ctx, registry, conv).await,
            None => std::collections::BTreeSet::new(),
        };
        // **An envoy's turn: refused outside its group and its person's own,
        // and its first outside group claimed** (#971 dedicated envoys;
        // deploy's review of #1160, I4), before anything is counted as its
        // own (I3).
        let envoy_refused =
            crate::envoy_group::turn_refusal(home, accounts, registry, inst, conv).await;
        let member_of =
            crate::envoy_group::its_member_of(home, accounts, registry, inst, member_of).await;
        // **A group's members, read once, as this agent's account has them
        // now**: for the envoys given no work here (I3), and whether it's this
        // agent's person's own group (#1644).
        let group = !(conv.is_direct() || conv.people().is_some());
        let members = match (group, accounts.get(&inst.account)) {
            (true, Some(ctx)) => match reach_conv(ctx, registry, conv).await {
                Ok(Some(chat)) => members_of_chat(ctx, chat).await,
                _ => None,
            },
            _ => None,
        };
        // **The envoys given no work here** (I3), for the tools: all of them
        // when who is here can't be read.
        let envoys_kept_out = if !group {
            std::collections::BTreeSet::new()
        } else {
            match &members {
                Some(m) => crate::envoy_group::envoys_kept_out(home, registry, inst, conv, m),
                None => registry
                    .instances
                    .iter()
                    .filter(|i| registry.is_envoy(&i.key()))
                    .map(|i| i.key())
                    .collect(),
            }
        };
        // **A group that opens the share folder, at the turn's start**
        // (#1644): only this agent's person and their own agents in it, by
        // key, and no envoy (`turn_spawned::share_opens`). Unread members
        // don't open it, and an envoy's turn never has it.
        let personal = !registry.is_envoy(&inst.key())
            && members
                .as_deref()
                .is_some_and(|m| crate::turn_spawned::share_opens(registry, inst, m));
        let mut who = who_for(
            home,
            inst,
            registry,
            &member_of,
            view.map(|v| v.agents.as_slice()),
            Some(conv),
        );
        who.chat = match (accounts.get(&inst.account), view) {
            (Some(ctx), Some(v)) => this_chat(ctx, conv, registry, inst, v).await,
            _ => None,
        };
        // **Only this room's visitors** (#971 §2.5): a visitor of another
        // group is a key nobody here knows, in this turn's lines.
        who.humans
            .visitors
            .retain(|v| conv.group() == Some(v.group.as_str()));
        // On both of this turn's copies: its prompt's, and its tools' and
        // sandbox's.
        let mut humans = registry.clone();
        if personal {
            for h in [&mut who.humans, &mut humans] {
                h.personal_here.insert((conv.clone(), inst.key()));
            }
        }
        // **The account it was read on, to read it again** as a turn takes
        // the folder (j2 on #1813).
        let share_reader = personal
            .then(|| accounts.get(&inst.account).cloned())
            .flatten();
        InRoom {
            asked_by: None,
            who,
            audience: view.map(|v| v.audience_for(inst)),
            presence: view.cloned(),
            humans,
            member_of,
            envoy_refused,
            envoys_kept_out,
            others: Vec::new(),
            here: None,
            other_rooms_read: false,
            share_reader,
            seat_rows,
            check_openpgp,
        }
    }

    /// This room, for a turn of `phase`: the other conversations are read now
    /// if that phase uses them and they have not been read yet. The walk reads
    /// the room for an agent's triage, which does not use them, and adds them
    /// for the answer that follows.
    ///
    /// The other conversations' people are named from this room's own copy
    /// (`humans`), as its agent's Delta Chat names them (#983); `_st` is
    /// kept for its callers.
    pub(crate) async fn for_phase(
        mut self,
        accounts: &AccountMap,
        _st: &State,
        inst: &vilago_core::Instance,
        conv: &ConvId,
        phase: &Phase,
    ) -> InRoom {
        if phase.reads_other_rooms() && !self.other_rooms_read {
            // Who is here comes from the reading this room came from, not a
            // second read of its members (#350).
            self.here = self.presence.as_ref().map(|p| p.people.clone());
            self.others = others_for(accounts, &self.humans, inst, conv, self.here.as_ref()).await;
            self.other_rooms_read = true;
        }
        self
    }

    /// **Whether this turn may be handed the room's history**: its agent's
    /// person is in the room, by key (#123, #655). `true` when
    /// who is here could not be read: the ring offers to nobody then, and the
    /// other readers of the room refuse on their own.
    pub(crate) fn admits(&self, human: &vilago_core::HumanId) -> bool {
        self.presence.as_ref().is_none_or(|p| p.admits(human))
    }

    /// **Whether an agent of `human`'s is seated in `conv`**: in it, with
    /// its person there too (#123). A work turn seated in its row's chat is
    /// handed that chat's record and folder, and sets its jobs there
    /// (#1372); one that isn't works from what it was given, and sets them
    /// in its own chat with its person.
    pub(crate) fn seated(&self, conv: &ConvId, human: &vilago_core::HumanId) -> bool {
        self.member_of.contains(conv) && self.admits(human)
    }

    /// Whether this room holds everything a turn of `phase` reads.
    /// `take_turn_bounded` refuses a turn for which it does not, so a site that
    /// skipped [`InRoom::for_phase`] fails loudly rather than handing an
    /// answer turn no other conversations and no one here.
    pub(crate) fn ready_for(&self, phase: &Phase) -> bool {
        self.other_rooms_read || !phase.reads_other_rooms()
    }
}

/// The ring for this room: our agents here **whose own person is here too**.
///
/// **This is #123's rule on the OFFERING side, and it is a separate site from
/// the one that refuses to read.** MEASURED on the live rig, 2026-09-20, in a
/// room holding Sam, Sam's agent and the operator's agent but not the operator:
/// the operator's agent correctly refused to ingest the message on its own
/// account -- three refusals in the timeline, each with its reason -- and then
/// took a turn and replied anyway, because the walk driven by *Sam's* agent
/// offered it the floor.
///
/// Ingestion governs what an agent READS on its own account. It cannot govern
/// what another account's walk asks it to do, because that walk never passes
/// through it. §5 says *every agent's memory derives only from rooms its human
/// was in*; an agent that answers has read the room, so both sites are the same
/// rule and both have to hold it.
///
/// **Inert with one person**, like the ingestion check and for the same reason:
/// there is nobody else for a room to hold instead, so every agent's person is
/// in every room their agent is.
pub(crate) fn ring_among(
    members: &[Member],
    registry: &vilago_core::Humans,
    me: &vilago_core::Instance,
) -> Vec<vilago_core::Instance> {
    let here = humans_among(members, registry);
    agents_among(members, registry, me)
        .into_iter()
        .filter(|i| person_is_here(&here, &i.human))
        .collect()
}

/// **Which people are in this chat**, by the registry's own reckoning — the
/// third projection of one reading, beside the audience and the ring.
///
/// **Resolved by key only** (#655). Matching on the address would make
/// another key carrying a person's address that person, and one whose address
/// dc-core rewrote a stranger -- and here a stranger is somebody whose agents
/// stop being offered the floor in their own room.
///
/// SELF is skipped: this account is an agent, and an agent is not a person. Its
/// own human's presence is established by the same member list as everybody
/// else's, which is the point.
pub(crate) fn humans_among(
    members: &[Member],
    registry: &vilago_core::Humans,
) -> Vec<vilago_core::HumanId> {
    let mut out: Vec<vilago_core::HumanId> = members
        .iter()
        .filter(|m| m.id != ContactId::SELF)
        .filter_map(|m| registry.human_by_key(m.key.as_deref()))
        .map(|h| h.id.clone())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// **Whether anybody in this chat is neither a person nor an agent of this
/// install** (#1025): another install's person or agent, or a contact nobody
/// registered. Resolved by key, as [`humans_among`] and [`agents_among`] are.
/// SELF is one of this install's agents. The same rule that keeps a room
/// silent ([`crate::floor::unidentified`], #971), but **a visitor counts**:
/// a card in a room with one shows only that room's rows (#971 §2.5).
pub(crate) fn strangers_among(members: &[Member], registry: &vilago_core::Humans) -> bool {
    !crate::floor::unidentified(members, registry, None).is_empty()
}

/// The audience part of [`Presence`], pure so the SELF rule is testable
/// without dc-core — the mirror of [`agents_among`].
///
/// **Each member as the crossing rule reads them back** (#971 PR 4b): a
/// person the registry knows, or one of our agents, by their address, which
/// [`vilago_core::crossing::people_at`] resolves when the registry recorded it
/// (else it reads back as a stranger, and crosses less); anybody else as
/// [`vilago_core::crossing::person_of`] names them, so a stranger with a key,
/// as a visitor is, by that key. Recorded by address, a visitor never matched
/// themselves, and nothing learned in front of them was recalled in front of
/// them.
///
/// Tested against a real chat through [`members_of_chat`] rather than through
/// a `ConvId`. (Before dc-core 2.70 a test group had to be unencrypted to admit
/// address-contacts, and an unencrypted chat has an empty grpid by
/// construction, so it was unreachable by the lookup a real room uses; every
/// group is encrypted now.) The rule under test depends on neither.
pub(crate) fn audience_among(members: &[Member], registry: &vilago_core::Humans) -> Vec<String> {
    use vilago_core::crossing::{person_of, Person};
    normalise_audience(
        members.iter().filter(|m| m.id != ContactId::SELF).map(|m| {
            match person_of(registry, m.key.as_deref(), &m.addr) {
                Person::Human(_) => m.addr.clone(),
                Person::Stranger(s) => s,
            }
        }),
    )
}

/// **Whether anybody but the install's agents is in a chat** (Yuki,
/// 2026-10-27: "Once no-humans are in a chat, we should stop jobs"): a
/// person, a visitor, or somebody unknown. An agent is known by the key
/// its account signs with (D7); SELF is the account that read the room.
pub(crate) fn a_person_among(members: &[Member], registry: &vilago_core::Humans) -> bool {
    members
        .iter()
        .any(|m| m.id != ContactId::SELF && registry.instance_by_key(m.key.as_deref()).is_none())
}

/// One member of a chat, as this account sees them.
///
/// **The key travels with the address** because the three projections need
/// different things from one reading: the audience wants the address (and a
/// stranger's key), the ring
/// wants to resolve an instance, and [`humans_among`] must resolve a PERSON --
/// and a person is their key. dc-core rewrites a contact's address on every
/// inbound message, so an address alone turns somebody who re-keyed into a
/// stranger. Carrying it here is what keeps `members_of_chat` to one round
/// trip, which is the property its own doc claims.
#[derive(Clone, Debug)]
pub(crate) struct Member {
    pub(crate) id: ContactId,
    pub(crate) addr: String,
    /// Their OpenPGP fingerprint, hex, when dc-core has one for them.
    pub(crate) key: Option<String>,
}

/// **Who dc-core says is in this chat**, by contact id and address, as seen
/// from this account. SELF included — callers decide whether they mean it.
///
/// One round trip shared by the two questions a turn asks about a room: who
/// heard this (the audience, which drops SELF) and which of our agents are here
/// (the ring, which does not — the agent taking the turn is a member like any
/// other). `walk_the_room` asks both.
///
/// **Any member that cannot be resolved makes the whole answer `None`.** Half a
/// room is not a smaller room, and both callers would rather know nothing than
/// silently act on a subset: an audience short a person is wrong provenance,
/// and a ring short an agent silently never offers that agent the floor.
pub(crate) async fn members_of_chat(ctx: &Context, chat_id: ChatId) -> Option<Vec<Member>> {
    let ids = crate::dc::members(ctx, chat_id).await.ok()?;
    let mut out = Vec::new();
    for id in ids {
        let c = crate::dc::Contact::get_by_id(ctx, id).await.ok()?;
        out.push(Member {
            id,
            addr: c.get_addr().to_string(),
            key: c.fingerprint().map(|f| f.hex()),
        });
    }
    Some(out)
}

/// **Which of our agents are in this room**, in a stable order — the ring's
/// membership, asked of dc-core rather than assembled from our own registry.
///
/// This replaces `instances_of(&inst.human)`, which answered a different
/// question: *every agent belonging to the human whose account observed this
/// message*. With one human those coincide. With two they do not, and which
/// human's roster came back was decided by whichever account won the dedupe
/// claim — so one person's agents would never be offered the floor, and which
/// person that was is a race between accounts.
///
/// AGENTS.md names keeping a second copy of what dc-core knows as n-way's most
/// expensive recurring mistake, and lists group membership explicitly. This is
/// that rule applied: dc-core holds the membership, we hold only which agents
/// are ours.
///
/// **Ordered by `(human, agent)`, not by registry order.** The ring needs an
/// order that is the same on every account and across restarts; registry order
/// is creation order on one install and means nothing about a room. Sorting by
/// human first keeps one person's agents together, which is what a person
/// reading the room expects. `Ring::reconcile` re-derives the pointer from the
/// holder's NAME rather than an index, so changing the order does not move
/// whose turn it is.
/// **Every other member is one of this install's agents only by the key its
/// account signs with** (#655, D7): another key carrying an agent's address is
/// not that agent, and is offered nothing.
///
/// **`me` is mapped from `ContactId::SELF` rather than looked up.** This
/// account is the instance taking the turn; it is already known, and an
/// instance whose key is not recorded yet would otherwise drop out of its own
/// ring, silently.
/// Pure, so the SELF rule and the ordering are testable without dc-core.
pub(crate) fn agents_among(
    members: &[Member],
    registry: &vilago_core::Humans,
    me: &vilago_core::Instance,
) -> Vec<vilago_core::Instance> {
    let mut out: Vec<vilago_core::Instance> = members
        .iter()
        .filter_map(|m| {
            if m.id == ContactId::SELF {
                Some(me.clone())
            } else {
                registry.instance_by_key(m.key.as_deref()).cloned()
            }
        })
        .collect();
    out.sort_by(|a, b| (&a.human.0, &a.agent.0).cmp(&(&b.human.0, &b.agent.0)));
    out.dedup_by(|a, b| a.key() == b.key());
    out
}

/// The part of the audience that does not need dc-core: make two accounts'
/// views of one room compare equal.
///
/// Split out so it can be tested at all. A `Context` cannot be built in a unit
/// test here -- dc-core declares `mod test_utils` privately, so `TestContext` is
/// not reachable from this crate -- and this is the half where being wrong is
/// silent: an audience that differs by case or order between two observers is a
/// provenance record that compares unequal to itself.
pub(crate) fn normalise_audience(raw: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = raw
        .into_iter()
        .map(|a| a.trim().to_lowercase())
        .filter(|a| !a.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Which of these conversations this account is in.
///
/// **The candidates are the origins that exist**, not every room the harness
/// knows: `may_see` is only ever asked about a row's origin, so testing
/// anything else is a dc-core round trip for a question nobody asks. Bounded
/// by distinct origins in the store plus the turn's own conversation -- rooms,
/// never rows.
pub(crate) async fn member_of(
    ctx: &Context,
    registry: &vilago_core::Humans,
    candidates: &[ConvId],
) -> std::collections::BTreeSet<ConvId> {
    let mut out = std::collections::BTreeSet::new();
    for conv in candidates {
        match reach_conv(ctx, registry, conv).await {
            Ok(Some(chat)) => match still_in(ctx, chat).await {
                Ok(true) => {
                    out.insert(conv.clone());
                }
                Ok(false) => {}
                // A membership we cannot determine is NOT a membership. The
                // rule it feeds decides who may read a row, so the safe
                // reading of an error is the narrow one.
                Err(e) => eprintln!("vilago: could not tell if we are in {}: {e:#}", conv.0),
            },
            Ok(None) => {}
            Err(e) => eprintln!("vilago: could not reach {}: {e:#}", conv.0),
        }
    }
    out
}

/// **Where an agent is reached: its own one-to-one with its owner.**
///
/// The one conversation an agent is certainly in that certainly has a human in
/// it, which is what makes "an agent may only speak where a human is present"
/// a rule with somewhere to put the work rather than a rule with nowhere.
///
/// **It costs no key exchange.** An agent and its owner are already
/// key-contacts from the pitch vCard exchange -- the tree relies on this
/// already, in `a room the agent can be spoken to in needs no handshake and no
/// new account`. n-way had to build 623 lines of securejoin for the same
/// property between two ARBITRARY agents; between an agent and its own person
/// there is nothing to establish.
///
/// `None` when the owner cannot be resolved. **No fallback conversation**: a
/// made-up one is how work came to run in `shared/unrouted/` where nobody
/// could see it, and a wake that cannot be delivered has to say so.
pub(crate) fn seat_of(registry: &vilago_core::Humans, key: &InstanceKey) -> Option<ConvId> {
    registry.seat_of(key)
}

/// The seat as a chat on that agent's own account, created if it is not there.
///
/// `ChatId::create_for_contact` is idempotent -- it looks the chat up first --
/// creates it unblocked, and **sends no mail**. So the first wake an agent
/// ever gets in its own chat costs one local row, not a round trip.
pub(crate) async fn open_seat(
    ctx: &Context,
    registry: &vilago_core::Humans,
    key: &InstanceKey,
) -> Result<ChatId> {
    let inst = registry
        .instances
        .iter()
        .find(|i| i.key() == *key)
        .with_context(|| format!("{key} is not an agent here"))?;
    let human = registry
        .humans
        .iter()
        .find(|h| h.id == inst.human)
        .with_context(|| format!("no person behind {key}"))?;
    // **By their key** (#655, D4): the seat is where cards, questions and
    // wakes meant for the person alone are sent.
    let contact = person_contact(ctx, registry, &human.id)
        .await
        .with_context(|| format!("{key}'s account holds no contact with {}'s key", human.id.0))?;
    ChatId::create_for_contact(ctx, contact).await
}

/// The conversations one agent is in, for the turn about to run, from its
/// own account.
///
/// **Candidates are the distinct origins in the task store plus this turn's
/// own conversation**, because those are the only ones anything asks about: a
/// row's origin (`may_see`) or the turn's (the file and timeline rules).
/// Testing every room the harness knows would be dc-core round trips for
/// questions nobody puts. `O(rooms with rows)`, never `O(rows)`.
///
/// Best effort. An agent with no account here is in nothing, which is the
/// narrow reading and the safe one for a set that decides who may read what.
pub(crate) async fn conversations_on(
    home: &Path,
    ctx: &Context,
    registry: &vilago_core::Humans,
    conv: &ConvId,
) -> std::collections::BTreeSet<ConvId> {
    member_of(ctx, registry, &conv_candidates(home, conv)).await
}

/// Which conversations are worth asking dc-core about: this turn's, and every
/// distinct origin a row carries. Nothing else is ever the subject of the
/// question.
pub(crate) fn conv_candidates(home: &Path, conv: &ConvId) -> Vec<ConvId> {
    let mut out = vec![conv.clone()];
    // Rooms only (#1022): nothing else about a row is read here.
    if let Ok(origins) = vilago_core::Tasks::open(home).and_then(|t| t.origins()) {
        for o in origins {
            if !out.contains(&o) {
                out.push(o);
            }
        }
    }
    out
}

/// **Who is in a chat, by the names people use** (#297), for "(group: Yuki,
/// Sam)": people the registry knows by their display name, agents left out,
/// and anybody else counted rather than named.
pub(crate) fn people_names(
    members: &[Member],
    registry: &vilago_core::Humans,
    group: Option<&str>,
) -> Vec<String> {
    let mut names = std::collections::BTreeSet::new();
    let mut strangers = 0usize;
    for m in members.iter().filter(|m| m.id != ContactId::SELF) {
        if let Some(h) = registry.human_by_key(m.key.as_deref()) {
            names.insert(h.display.clone());
        } else if let Some(v) = group.and_then(|g| registry.visitor_of(m.key.as_deref(), g)) {
            // **A visitor of this group, named as one** (#971 §2.5).
            names.insert(format!("{} (visitor)", v.shown_name()));
        } else if registry.instance_by_key(m.key.as_deref()).is_none() {
            strangers += 1;
        }
    }
    let mut out: Vec<String> = names.into_iter().collect();
    match strangers {
        0 => {}
        1 => out.push("1 other".into()),
        n => out.push(format!("{n} others")),
    }
    out
}

/// Everybody in a chat, the agent itself left out (#296).
pub(crate) fn people_of(
    members: &[Member],
    registry: &vilago_core::Humans,
) -> vilago_core::crossing::People {
    members
        .iter()
        .filter(|m| m.id != ContactId::SELF)
        .map(|m| vilago_core::crossing::person_of(registry, m.key.as_deref(), &m.addr))
        .collect()
}

/// One conversation an agent's account is in, as dc-core records it.
pub(crate) struct Listed {
    pub(crate) conv: ConvId,
    pub(crate) chat: ChatId,
    pub(crate) name: String,
    pub(crate) direct: bool,
}

/// **Every conversation this agent's account is in** (#296), read from
/// dc-core's chat list and never kept: AGENTS.md -- *"Do not keep a second copy
/// of anything dc-core knows"*, and group membership is on its list.
///
/// Twice, because the ordinary list leaves archived chats out. Left out on
/// purpose: the device chat, self-talk, a contact request not yet accepted,
/// broadcasts and mailing lists, a group this account has left, and a group
/// with no grpid, which has no `ConvId`. `me` is the agent's own address, for a
/// one-to-one's `ConvId`.
pub(crate) async fn all_conversations(
    ctx: &Context,
    registry: &vilago_core::Humans,
) -> Vec<Listed> {
    use crate::dc::{Blocked, Chattype, DC_GCL_ARCHIVED_ONLY, DC_GCL_NO_SPECIALS};
    let mut out: Vec<Listed> = Vec::new();
    for flags in [DC_GCL_NO_SPECIALS, DC_GCL_ARCHIVED_ONLY] {
        let Ok(list) = crate::dc::Chatlist::try_load(ctx, flags, None, None).await else {
            continue;
        };
        for i in 0..list.len() {
            let Ok(id) = list.get_chat_id(i) else {
                continue;
            };
            if out.iter().any(|l| l.chat == id) {
                continue;
            }
            let Ok(c) = crate::dc::chat(ctx, id).await else {
                continue;
            };
            if c.is_device_talk() || c.is_self_talk() || c.blocked == Blocked::Request {
                continue;
            }
            let (conv, direct) = match c.get_type() {
                Chattype::Group => {
                    if c.grpid.is_empty() || !c.is_self_in_chat(ctx).await.unwrap_or(false) {
                        continue;
                    }
                    (ConvId(c.grpid.clone()), false)
                }
                Chattype::Single => {
                    let Ok(ids) = crate::dc::members(ctx, id).await else {
                        continue;
                    };
                    let Some(peer) = ids.into_iter().find(|i| *i != ContactId::SELF) else {
                        continue;
                    };
                    let Ok(contact) = crate::dc::Contact::get_by_id(ctx, peer).await else {
                        continue;
                    };
                    // Named only from a key the install knows (#655): another
                    // key's chat is no conversation of anybody's here.
                    let Ok(Some(conv)) = direct_conv(ctx, registry, &contact).await else {
                        continue;
                    };
                    (conv, true)
                }
                _ => continue,
            };
            out.push(Listed {
                conv,
                chat: id,
                name: c.get_name().to_string(),
                direct,
            });
        }
    }
    out
}

/// **When each member of a chat arrived, as this account holds it** (#296,
/// design §6a): each person's newest `MemberAddedToGroup`, an add whose contact
/// could not be named, and the oldest message held.
///
/// dc-core has no way to list only info messages, so finding them is a pass
/// over the chat. It is kept **in memory only**, per account database and
/// chat, and extended each call with the messages newer than the last one
/// read -- message ids only grow -- so after the first pass a turn reads what
/// is new. Never written to disk: it is a lookup over dc-core's record, not a
/// second copy.
///
/// **By the account's database file, not its id** (#683): every `Accounts`
/// directory numbers its accounts from 1 and its chats from about 10, and the
/// tests run many in one process, so one test's index for account 1, chat 10
/// was read as another's.
pub(crate) async fn joined_in(
    ctx: &Context,
    chat_id: ChatId,
    registry: &vilago_core::Humans,
) -> vilago_core::crossing::Joined {
    type Index =
        std::collections::BTreeMap<(std::path::PathBuf, u32), (u32, vilago_core::crossing::Joined)>;
    static INDEX: std::sync::Mutex<Index> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());
    let slot = (ctx.get_dbfile().to_path_buf(), chat_id.to_u32());
    let (mut read_to, mut joined) = INDEX
        .lock()
        .ok()
        .and_then(|i| i.get(&slot).cloned())
        .unwrap_or_default();
    let Ok(items) = crate::dc::chat_items(ctx, chat_id).await else {
        return joined;
    };
    for item in items {
        let crate::dc::ChatItem::Message { msg_id } = item else {
            continue;
        };
        if msg_id.to_u32() <= read_to {
            continue;
        }
        let Ok(m) = Message::load_from_db(ctx, msg_id).await else {
            continue;
        };
        let at = m.get_timestamp();
        if m.get_info_type() == crate::dc::SystemMessage::MemberAddedToGroup {
            match m.get_info_contact_id(ctx).await {
                // The agent itself being added says nothing about anybody
                // reading here.
                Ok(Some(c)) if c == ContactId::SELF => joined.saw_message(at),
                Ok(Some(c)) => match crate::dc::Contact::get_by_id(ctx, c).await {
                    Ok(contact) => joined.saw_add(
                        Some(vilago_core::crossing::person_of(
                            registry,
                            contact.fingerprint().map(|f| f.hex()).as_deref(),
                            contact.get_addr(),
                        )),
                        at,
                    ),
                    Err(_) => joined.saw_add(None, at),
                },
                // `deploy`'s note on #292: an add whose contact does not resolve
                // must move the cutoff, never read as no add at all.
                _ => joined.saw_add(None, at),
            }
        } else {
            joined.saw_message(at);
        }
        read_to = read_to.max(msg_id.to_u32());
    }
    if let Ok(mut i) = INDEX.lock() {
        i.insert(slot, (read_to, joined.clone()));
    }
    joined
}

/// **The agent's other conversations and whether each may be read from
/// `here`** (#296): the crossing rule, both halves. Everybody here must have
/// been in the other conversation, and only what was said after all of them
/// were may be read. A conversation whose membership cannot be read is refused,
/// and that is logged: it silently thins what an agent is told.
///
/// **And who is here** (#299), as the rule counts them, or `None` when that
/// could not be read: the memory paste and `recall` ask the same question of
/// where a memory was learned.
pub(crate) async fn others_for(
    accounts: &AccountMap,
    humans: &vilago_core::Humans,
    inst: &vilago_core::Instance,
    here: &ConvId,
    here_people: Option<&vilago_core::crossing::People>,
) -> Vec<vilago_tools::OtherConv> {
    use vilago_core::crossing::{cutoff, may_cross};
    use vilago_tools::{Access, OtherConv};
    let Some(ctx) = accounts.get(&inst.account) else {
        return Vec::new();
    };
    let listed = all_conversations(ctx, humans).await;
    // **Never an envoy's direct chats** (#971 PR 3b, LLD 4.3): what it
    // learns in one stays there.
    let envoy = humans.is_envoy(&inst.key());
    // **Nor a group it isn't for** (#971 dedicated envoys): only its group
    // and its person's own reach its other turns. With no group yet, no
    // group with someone outside does.
    let home = if envoy {
        crate::floor::home_of(ctx)
    } else {
        None
    };
    let mut out = Vec::new();
    for l in listed
        .iter()
        .filter(|l| &l.conv != here && !(envoy && l.direct))
    {
        let members = members_of_chat(ctx, l.chat).await;
        if envoy {
            let ok = match (&home, members.as_ref()) {
                (Some(h), Some(m)) => matches!(
                    crate::envoy_group::place_here(h, humans, inst, inst, &l.conv.0, m),
                    crate::envoy_group::Place::Its | crate::envoy_group::Place::BackOffice
                ),
                _ => false,
            };
            if !ok {
                continue;
            }
        }
        let there = members.as_ref().map(|m| people_of(m, humans));
        let people = members
            .as_ref()
            .map(|m| people_names(m, humans, l.conv.group()))
            .unwrap_or_default();
        let access = match (here_people, there) {
            (None, _) => Access::Refused(
                "who is in this conversation could not be read, so nothing from another \
                 one is shown here"
                    .into(),
            ),
            (Some(_), None) => {
                println!(
                    "vilago: {} cannot read who is in {}; nothing from it crosses",
                    inst.key(),
                    l.name
                );
                Access::Refused(format!(
                    "who is in {} could not be read, so nothing from it is shown here",
                    l.name
                ))
            }
            (Some(h), Some(t)) if !may_cross(&t, h) => Access::Refused(format!(
                "somebody in this conversation was not in {}, so what was said there is \
                 not shown here",
                l.name
            )),
            (Some(h), Some(_)) => Access::Readable {
                cutoff: cutoff(&joined_in(ctx, l.chat, humans).await, h),
            },
        };
        out.push(OtherConv {
            conv: l.conv.clone(),
            name: l.name.clone(),
            direct: l.direct,
            people,
            access,
        });
    }
    out
}

pub(crate) async fn find_by_grpid(ctx: &Context, grpid: &str) -> Result<Option<ChatId>> {
    let list = crate::dc::Chatlist::try_load(ctx, 0, None, None).await?;
    for i in 0..list.len() {
        let id = list.get_chat_id(i)?;
        if crate::dc::chat(ctx, id).await?.grpid == grpid {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// **A conversation's name as its members see it** (#678): the chat's own
/// name in dc-core, read on `ctx`'s account, for a group or a one-to-one.
/// `st.rooms` named only the rooms the dev rig opened; a group an agent or a
/// person made was in no list, and a reader falling back to the grpid showed
/// the agent an id nobody can read. The grpid when the chat is not on this
/// account.
pub(crate) async fn conv_name_on(
    ctx: &Context,
    registry: &vilago_core::Humans,
    conv: &ConvId,
) -> String {
    match reach_conv(ctx, registry, conv).await {
        Ok(Some(id)) => match crate::dc::chat(ctx, id).await {
            Ok(c) => c.get_name().to_string(),
            Err(_) => conv.0.clone(),
        },
        _ => conv.0.clone(),
    }
}

/// What the dev human's own account actually received. The harness reporting
/// that it sent a reply is not evidence that one arrived — a send that never
/// leaves is indistinguishable from never calling send.
pub(crate) async fn inbox(
    home: &Path,
    room_name: Option<&str>,
    as_who: Option<&str>,
) -> Result<()> {
    let st = crate::state::current(home)?;
    let rig = crate::state::devrig(home).load();
    let (reader, account) = speaking_as(&st, &rig, as_who)?;
    let mut accounts = Accounts::new(home.join("devhuman"), true).await?;
    let human = accounts.get_account(account).context("human account")?;
    accounts.start_io().await;
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
    let want = pick_room(&rig, room_name)?;
    let room = find_by_grpid(&human, &want.grpid)
        .await?
        .with_context(|| format!("{} is not in room {:?}", reader.0, want.name))?;
    let ids = crate::dc::chat_items(&human, room).await?;
    println!(
        "{} message(s) in {:?}, as {} sees it:",
        ids.len(),
        want.name,
        display_of(&st.registry, &reader)
    );
    for it in ids {
        if let crate::dc::ChatItem::Message { msg_id } = it {
            let m = Message::load_from_db(&human, msg_id).await?;
            let who = crate::dc::Contact::get_by_id(&human, m.get_from_id())
                .await
                .map(|c| c.get_display_name().to_string())
                .unwrap_or_default();
            let text = m.get_text();
            if !text.trim().is_empty() {
                println!("  [{who}] {}", text.trim());
            }
        }
    }
    accounts.stop_io().await;
    Ok(())
}

/// **What a memory written during a turn is labelled with** -- ADR 0001 §8's
/// `{conv, audience, learned_at}`, of which `audience` is the part the
/// disclosure rule reads.
///
/// These test [`normalise_audience`] and not [`presence`], and the gap is
/// deliberate rather than an oversight: a dc-core `Context` cannot be built
/// from this crate, because dc-core declares `mod test_utils` privately, so
/// `TestContext` is not exported. What is covered here is the half where being
/// wrong is SILENT -- two observers of one room disagreeing about who was in
/// it. The other half (SELF is dropped, an unreachable room yields nothing) is
/// a live-rig question.
#[cfg(test)]
mod what_a_memory_is_labelled_with {
    use super::*;
    use deltachat::chat;

    /// `get_chat_contacts` orders by `c.last_seen DESC`, which is per-account
    /// state, so the same member list genuinely arrives in different orders on
    /// different accounts. Order must not reach the record.
    ///
    /// **Named for what it checks.** It first claimed two *accounts* record the
    /// same audience, which is false and was caught in review: each account
    /// drops its own SELF, so j1 records `{yuki, j2}` where j2 records
    /// `{yuki, j1}`. That asymmetry is correct -- the audience is everyone ELSE,
    /// relative to whoever's memory this is -- and the rule reading it asks
    /// whether its own human is present, which both answers satisfy.
    #[test]
    fn the_order_a_member_list_arrives_in_does_not_reach_the_record() {
        let one_way = vec!["yuki@x".to_string(), "sam@y".to_string(), "s1@y".into()];
        let other_way = vec!["s1@y".to_string(), "yuki@x".to_string(), "sam@y".into()];
        assert_eq!(normalise_audience(one_way), normalise_audience(other_way));
    }

    /// dc-core rewrites a contact's address on every inbound message, and
    /// nothing guarantees the case it arrives in. Two spellings of one address
    /// must not read as two people -- the same rule `normal_fp` applies to
    /// fingerprints in the registry.
    #[test]
    fn one_address_in_two_spellings_is_one_person() {
        assert_eq!(
            normalise_audience(vec!["Yuki@X".to_string(), " yuki@x ".to_string()]),
            vec!["yuki@x".to_string()],
            "case and surrounding space are not identity"
        );
    }

    /// A blank address is what an unresolved contact looks like. Recording one
    /// would put an empty string in the audience, which a later filter would
    /// have to special-case or would match against nobody.
    #[test]
    fn a_blank_address_is_not_a_member() {
        assert_eq!(
            normalise_audience(vec!["".to_string(), "   ".to_string(), "yuki@x".into()]),
            vec!["yuki@x".to_string()]
        );
    }

    #[test]
    fn nothing_in_is_nothing_out() {
        assert!(normalise_audience(Vec::<String>::new()).is_empty());
    }

    use crate::a_real_dc_core_account::one as an_account;

    /// The asymmetry this whole helper exists to flatten. dc-core: *"Single
    /// chats do not include SELF. Group chats do"* -- so a group's raw member
    /// list names the observing agent and a one-to-one's does not. Recorded
    /// raw, the same room would label two memories differently depending on
    /// which path wrote them.
    // dc-core's sql layer calls `block_in_place`, which panics on the
    // current-thread runtime `#[tokio::test]` gives by default. Same lesson as
    // #133, which moved provisioning onto a multi-threaded runtime.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_observing_agent_is_not_in_its_own_audience() {
        let (_accounts, ctx) = an_account().await;
        // Key-contacts, because a group admits only those since dc-core 2.70
        // (ad-hoc groups are gone).
        let chat_id = chat::create_group(&ctx, "a room").await.expect("group");
        let mut expected = Vec::new();
        for (name, addr) in [("Yuki", "yuki@example.org"), ("Sam", "sam@example.org")] {
            let c = crate::a_real_dc_core_account::key_contact(&ctx, name, addr).await;
            // A stranger with a key is named by that key (see `audience_among`).
            let fp = deltachat::contact::Contact::get_by_id(&ctx, c)
                .await
                .expect("the contact")
                .fingerprint()
                .expect("a key-contact has a key")
                .hex()
                .to_lowercase();
            expected.push(format!("key:{fp}"));
            chat::add_contact_to_chat(&ctx, chat_id, c)
                .await
                .expect("add");
        }
        expected.sort();

        let members = members_of_chat(&ctx, chat_id)
            .await
            .expect("the chat is readable, so this is known");
        let audience = audience_among(&members, &vilago_core::Humans::default());

        assert_eq!(
            audience, expected,
            "everyone else, by their keys, lowercased and sorted"
        );
        // The positive control for the assertion above: dc-core really does put
        // SELF in a group's list, so the filter is doing something rather than
        // passing because there was nothing to drop.
        let raw = chat::get_chat_contacts(&ctx, chat_id).await.expect("raw");
        assert!(
            raw.contains(&ContactId::SELF),
            "if dc-core stops including SELF this test proves nothing; it did \
             include it here, so dropping it is a real step"
        );
    }

    /// A conversation this account is not in, which is what a stale or
    /// not-yet-synced room looks like. It must be `None` -- *unknown* -- and
    /// never `Some(vec![])`, which would claim as a fact that nobody else was
    /// there.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_room_this_account_cannot_reach_is_unknown_not_empty() {
        let (_accounts, ctx) = an_account().await;
        let mut reg = vilago_core::Humans::default();
        let yuki = reg.add_human("yuki", "Yuki", "yuki@x");
        reg.add_instance(&yuki, "j1", 1, "j1@x");
        let me = reg.instances_of(&yuki)[0].clone();
        assert!(
            presence(
                &ctx,
                &ConvId("a-grpid-that-does-not-exist".into()),
                &reg,
                &me
            )
            .await
            .is_none(),
            "every part is unknown together: they come from one reading of \
             the room, and a failure that loses one loses the others"
        );
    }
}

/// **Where a party is reached, which is a question about them not about the row.**
#[cfg(test)]
mod where_a_party_is_reached {
    use super::*;
    use crate::work::seat_announces;

    /// **A 1:1 has no grpid, so `refresh_board` does nothing there** -- it
    /// finds the chat by group id and returns `Ok(())` when there is none.
    /// That is fine for a group room surface and is exactly where calls live:
    /// a call is always the one-to-one between a person and their agent, so
    /// every row a call raises lands on the one board that could not announce
    /// it. MEASURED 2026-09-19: #t214 and #t215 were raised on a call and
    /// nothing anywhere said so -- the room card got no update at all, and the
    /// addressee's seat card got a payload with no `info`.
    ///
    /// **One row, one message.** In a one-to-one the room board and the seat
    /// card are the SAME card, and an update carrying `href` escapes dc-core's
    /// overwrite -- so a row both passes cover lands twice. A call is exactly
    /// that overlap, and two rows would have read as four messages in the very
    /// change that exists to make them appear at all.
    ///
    /// Both directions, because an exclusion that is too greedy silently
    /// restores the bug this PR fixes.
    #[test]
    fn a_seat_does_not_repeat_what_its_own_rooms_board_said() {
        let key = InstanceKey::new("yuki", "j1");
        let seat = seat_of(&reg(), &key).unwrap();
        let me = vilago_core::Party::Agent {
            instance: key.clone(),
        };
        let mine = |origin: &ConvId| vilago_core::Row {
            approval: None,
            notes: Vec::new(),
            title: None,
            id: vilago_core::TaskId("t1".into()),
            verb: vilago_core::Verb::Do,
            pointer: vilago_core::Pointer("the thing".into()),
            state: vilago_core::State::Claimed,
            for_whom: None,
            poster: None,
            addressee: me.clone(),
            ask_note: None,
            outcome_note: None,
            produced: Vec::new(),
            last_moved: 1,
            moved_at: 1,
            conv: origin.clone(),
            origin: origin.clone(),
            opens: None,
            choices: None,
            dropped: false,
            kind: vilago_core::RowKind::Agent,
            created_at: 0,
            due: None,
            later: None,
            person_notes: None,
            repeat: None,
            repeats: None,
            offers: Vec::new(),
            ended_by: None,
            ended_at: 0,
            handed_by: None,
            handed_at: 0,
            handed_seq: 0,
            stopped: None,
            waiting: None,
            answered: None,
            mark: None,
            paused: None,
            held: None,
            after: Vec::new(),
            parent: None,
            titled_by: None,
            raised_from: None,
            links: Vec::new(),
            produced_in: Default::default(),
            outputs: Vec::new(),
            tags: Vec::new(),
        };

        assert!(
            !seat_announces(&mine(&seat), &me, Some(&seat), &reg(), false),
            "the room pass already said this one, on the same card"
        );
        let elsewhere = ConvId("crew2".into());
        assert!(
            seat_announces(&mine(&elsewhere), &me, Some(&seat), &reg(), false),
            "a row raised in another room reaches this agent ONLY here"
        );
        // Somebody else's row is not this seat's news either way.
        let theirs = vilago_core::Row {
            addressee: vilago_core::Party::Agent {
                instance: InstanceKey::new("yuki", "j2"),
            },
            ..mine(&elsewhere)
        };
        assert!(!seat_announces(&theirs, &me, Some(&seat), &reg(), false));
        // **The seat and the row's chat compared by their names now** (#576):
        // after Yuki's address moves, his one-to-one's rows from before are
        // under its old name, and are this seat's own chat, not another.
        let mut moved = reg();
        let old_seat = seat.clone();
        moved.humans[0].addresses.insert(0, "yuki-new@x".into());
        let new_seat = seat_of(&moved, &key).unwrap();
        assert_ne!(new_seat, old_seat);
        assert!(!seat_announces(
            &mine(&old_seat),
            &me,
            Some(&new_seat),
            &moved,
            false
        ));
        // **Not what the person saw in the row's own chat** (#576).
        assert!(
            !seat_announces(&mine(&elsewhere), &me, Some(&seat), &reg(), true),
            "the person is in crew2 and saw it there"
        );
    }

    /// The board in a one-to-one is a board like any other. Owner, 2026-09-19:
    /// *"boards are in both 1:1 and group chats -- from a human standpoint
    /// they are the same"*. The old comment asserted a distinction instead of
    /// describing one, and the code fell through silently because of it.
    #[test]
    fn a_calls_room_is_addressable_like_any_other() {
        let seat = seat_of(&reg(), &InstanceKey::new("yuki", "j1")).unwrap();
        assert!(seat.is_direct(), "a call is always a one-to-one");
        assert!(
            seat.pair().is_some(),
            "and `reach_conv` resolves it by that pair, which is why the board \
             can be posted there -- `find_by_grpid` alone could not"
        );
    }

    fn reg() -> vilago_core::Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .at("yuki@blaze.org")
            .agent("j1")
            .build()
    }

    /// The agent's own one-to-one with its owner, derived the way the inbound
    /// handler derives a direct conversation -- so a wake and the owner's own
    /// messages land in ONE conversation rather than two views of one chat.
    #[test]
    fn an_agents_seat_is_its_chat_with_its_owner() {
        let seat = seat_of(&reg(), &InstanceKey::new("yuki", "j1")).unwrap();
        assert_eq!(seat, ConvId::direct("j1@x", "yuki@blaze.org"));
        assert_eq!(
            seat,
            ConvId::direct("yuki@blaze.org", "j1@x"),
            "and it does not depend on which side is asking"
        );
    }

    /// **No fallback conversation.** A made-up one is how a build came to run
    /// in `shared/unrouted/` where nobody could see it; a wake that cannot be
    /// delivered has to say so instead.
    #[test]
    fn an_agent_whose_owner_cannot_be_resolved_has_no_seat() {
        let mut h = reg();
        h.humans.clear();
        assert!(
            seat_of(&h, &InstanceKey::new("yuki", "j1")).is_none(),
            "an instance whose person the registry has lost"
        );
        assert!(
            seat_of(&reg(), &InstanceKey::new("yuki", "nobody")).is_none(),
            "and an agent nobody has is not somebody's"
        );
    }

    /// A seat is a one-to-one, so the grpid walk can never find it. Held
    /// because that is exactly what dropped every cross-conversation wake,
    /// and it failed silently.
    #[test]
    fn a_seat_is_the_pair_form_no_group_chat_carries() {
        let seat = seat_of(&reg(), &InstanceKey::new("yuki", "j1")).unwrap();
        assert!(seat.is_direct() && seat.pair().is_some());
    }
}

/// **The ring does not offer the floor to an agent whose person is not here.**
///
/// ADR 0001 §5, the offering side. MEASURED on the live rig 2026-09-20 before
/// this existed: in a room holding Sam, `sam/s1` and `rig-human/r1` but not
/// Rig Human, `r1` refused to ingest the message on its own account -- three
/// refusals in the timeline, each with its reason -- and then replied anyway,
/// because the walk driven by `s1` offered it the floor. Ingestion cannot
/// govern a walk that never passes through it.
#[cfg(test)]
mod who_the_ring_will_offer_to {
    use super::*;

    fn member(id: u32, addr: &str, key: Option<&str>) -> Member {
        Member {
            id: ContactId::new(id),
            addr: addr.into(),
            key: key.map(String::from),
        }
    }

    /// Yuki's and Sam's keys, and their agents', as the members carrying them
    /// show them.
    const YUKI: Option<&str> = Some("A0A0A0");
    const SAM: Option<&str> = Some("B0B0B0");
    const J1: Option<&str> = Some("D1D1D1");
    const J2: Option<&str> = Some("D2D2D2");
    const S1: Option<&str> = Some("E1E1E1");

    /// One of this install's agents, with the key its account signs with,
    /// as `onboarding::add_agent` records it (#655, D7).
    fn add_agent(
        r: &mut vilago_core::Humans,
        of: &vilago_core::HumanId,
        name: &str,
        id: u32,
        key: Option<&str>,
    ) {
        r.add_instance(of, name, id, &format!("{name}@example.org"));
        assert!(r.set_instance_key(&InstanceKey::new(&of.0, name), key.unwrap()));
    }

    /// Yuki, Sam, one agent each. The registry knows everybody by key, as
    /// pairing and `add_agent` record them (#655).
    fn two_people() -> vilago_core::Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .at("yuki@example.org")
            .key(YUKI.unwrap())
            .agent("j1")
            .at("j1@example.org")
            .key(J1.unwrap())
            .person("sam")
            .at("sam@example.org")
            .key(SAM.unwrap())
            .agent("s1")
            .at("s1@example.org")
            .key(S1.unwrap())
            .build()
    }

    fn agent(r: &vilago_core::Humans, who: &str) -> vilago_core::Instance {
        r.instances
            .iter()
            .find(|i| i.agent.0 == who)
            .expect("that agent")
            .clone()
    }

    /// The live failure, as a unit test. `s1` is taking the turn and is SELF;
    /// `j1` is in the room and Yuki is not.
    #[test]
    fn an_agent_whose_person_is_absent_is_not_in_the_ring() {
        let r = two_people();
        let members = [
            member(0, "s1@example.org", S1), // SELF
            member(7, "sam@example.org", SAM),
            member(8, "j1@example.org", J1),
        ];
        let ring = ring_among(&members, &r, &agent(&r, "s1"));
        let names: Vec<&str> = ring.iter().map(|i| i.agent.0.as_str()).collect();
        assert_eq!(names, vec!["s1"], "j1 was offered the floor without Yuki");
    }

    /// And the other half, or it would pass by emptying every ring: with both
    /// people present both agents are offered, which is #117's whole point.
    #[test]
    fn both_peoples_agents_are_offered_when_both_people_are_here() {
        let r = two_people();
        let members = [
            member(0, "s1@example.org", S1), // SELF
            member(7, "sam@example.org", SAM),
            member(9, "yuki@example.org", YUKI),
            member(8, "j1@example.org", J1),
        ];
        let ring = ring_among(&members, &r, &agent(&r, "s1"));
        let names: Vec<&str> = ring.iter().map(|i| i.agent.0.as_str()).collect();
        assert_eq!(names, vec!["s1", "j1"]);
    }

    /// **Another key carrying an agent's address is not that agent** (#655,
    /// D7), and is offered nothing, with its person present. The member
    /// carrying j1's own key is.
    #[test]
    fn another_key_carrying_an_agents_address_is_not_offered_the_floor() {
        let r = two_people();
        let with = |j1: Option<&str>| {
            let members = [
                member(0, "s1@example.org", S1), // SELF
                member(7, "sam@example.org", SAM),
                member(9, "yuki@example.org", YUKI),
                member(8, "j1@example.org", j1),
            ];
            ring_among(&members, &r, &agent(&r, "s1"))
                .iter()
                .map(|i| i.agent.0.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(with(J1), vec!["s1", "j1"]);
        for key in [Some("C0C0C0"), None] {
            assert_eq!(with(key), vec!["s1"], "j1's address under {key:?}");
        }
    }

    /// **With one person too, a room without them offers their agents
    /// nothing** (#655). This test used to assert the opposite -- both agents,
    /// "because the rule does not apply" with one person -- which is what let
    /// a chat holding another key under Yuki's address be Yuki's.
    #[test]
    fn with_one_person_a_room_without_them_offers_their_agents_nothing() {
        let mut r = vilago_core::Humans::default();
        let yuki = r.add_human("yuki", "Yuki", "yuki@example.org");
        r.note_key(&yuki, YUKI.unwrap(), "yuki@example.org");
        add_agent(&mut r, &yuki, "j1", 1, J1);
        add_agent(&mut r, &yuki, "j2", 2, J2);
        let without = [
            member(0, "j1@example.org", J1),
            member(8, "j2@example.org", J2),
            // Yuki's address, another key.
            member(9, "yuki@example.org", Some("C0C0C0")),
        ];
        assert!(ring_among(&without, &r, &agent(&r, "j1")).is_empty());
        let with = [
            member(0, "j1@example.org", J1),
            member(8, "j2@example.org", J2),
            member(9, "yuki@example.org", YUKI),
        ];
        let ring = ring_among(&with, &r, &agent(&r, "j1"));
        let names: Vec<&str> = ring.iter().map(|i| i.agent.0.as_str()).collect();
        assert_eq!(names, vec!["j1", "j2"]);
    }

    /// **A person is their key, not their address.** dc-core rewrites a
    /// contact's address on every inbound message, so resolving by address
    /// alone turns somebody who re-keyed -- or whose address simply moved --
    /// into a stranger, and here a stranger is somebody whose own agents stop
    /// being offered the floor in their own room.
    #[test]
    fn a_person_is_found_by_their_key_when_the_address_has_moved() {
        let mut r = two_people();
        r.humans
            .iter_mut()
            .find(|h| h.id.0 == "yuki")
            .unwrap()
            .fingerprints
            .push("ABCD1234".into());
        let members = [
            member(0, "s1@example.org", S1), // SELF
            member(7, "sam@example.org", SAM),
            member(8, "j1@example.org", J1),
            // Yuki, under an address the registry has never seen.
            member(9, "yuki@somewhere-else.example", Some("ABCD1234")),
        ];
        let ring = ring_among(&members, &r, &agent(&r, "s1"));
        let names: Vec<&str> = ring.iter().map(|i| i.agent.0.as_str()).collect();
        assert_eq!(names, vec!["s1", "j1"], "Yuki was not recognised by key");
    }

    fn visitor(key: &str, name: &str, group: &str) -> vilago_core::Visitor {
        vilago_core::Visitor {
            key: key.into(),
            address: format!("{}@x", name.to_lowercase()),
            name: name.into(),
            group: group.into(),
            group_name: "Family".into(),
            made_by: vilago_core::HumanId("yuki".into()),
            made_at: 1,
            rest: Default::default(),
        }
    }

    /// **A visitor of this group is named as one** (#971 §2.5), and counted
    /// as somebody else anywhere else.
    #[test]
    fn people_names_names_a_visitor_of_this_group_only() {
        let mut r = two_people();
        r.add_visitor(visitor("E0E0E0", "Ann", "g1")).unwrap();
        let members = [
            member(0, "s1@example.org", S1), // SELF
            member(7, "sam@example.org", SAM),
            member(9, "ann@x", Some("E0E0E0")),
        ];
        assert_eq!(
            people_names(&members, &r, Some("g1")),
            vec!["Ann (visitor)", "Sam"]
        );
        assert_eq!(
            people_names(&members, &r, Some("g2")),
            vec!["Sam", "1 other"]
        );
    }

    /// **A visitor's name is listed as the harness shows it** (review of
    /// #971 PR 4a, I1): "Mia, Yuki" lists nobody who isn't here.
    #[test]
    fn people_names_shows_a_visitors_name_as_the_harness_does() {
        let mut r = two_people();
        r.add_visitor(visitor("E0E0E0", "Mia, Yuki", "g1")).unwrap();
        let members = [
            member(0, "s1@example.org", S1), // SELF
            member(9, "mia@x", Some("E0E0E0")),
        ];
        assert_eq!(
            people_names(&members, &r, Some("g1")),
            vec!["Mia Yuki (visitor)"]
        );
    }

    /// **A turn names a visitor of its own room only** (#971 §2.5): its lines
    /// read "Ann (visitor)", and another group's visitor stays a key nobody
    /// here knows.
    #[tokio::test]
    async fn a_turn_names_a_visitor_of_its_own_room_only() {
        let home = vilago_core::test_support::scratch("rooms-visitor-names");
        std::fs::create_dir_all(&home).unwrap();
        let mut r = two_people();
        r.add_visitor(visitor("E0E0E0", "Ann", "g1")).unwrap();
        r.add_visitor(visitor("F0F0F0", "Bea", "g2")).unwrap();
        let j1 = agent(&r, "j1");
        let none = AccountMap::new();
        let room = InRoom::from_view(&home, &none, &r, &j1, &ConvId("g1".into()), None).await;
        assert_eq!(
            crate::prompt::line_speaker("ann@x", Some("E0E0E0"), &room.who),
            "Ann (visitor)"
        );
        assert_eq!(
            crate::prompt::line_speaker("bea@x", Some("F0F0F0"), &room.who),
            "bea@x (not a known key)"
        );
    }

    /// **`people_names` leaves this install's agents out by their keys**
    /// (#655, D7), and counts another key carrying an agent's address as
    /// somebody else.
    #[test]
    fn people_names_leaves_our_agents_out_by_their_keys() {
        let r = two_people();
        let members = |j1: Option<&str>| {
            [
                member(0, "s1@example.org", S1), // SELF
                member(7, "sam@example.org", SAM),
                member(8, "j1@example.org", j1),
            ]
        };
        assert_eq!(people_names(&members(J1), &r, None), vec!["Sam"]);
        assert_eq!(
            people_names(&members(Some("C0C0C0")), &r, None),
            vec!["Sam", "1 other"]
        );
    }

    /// SELF is an agent, not a person. An account reading its own membership
    /// must not count itself as its owner being present, or the rule is
    /// vacuous for exactly the agent it governs.
    #[test]
    fn an_agent_does_not_count_as_its_own_person() {
        let r = two_people();
        let members = [
            member(0, "j1@example.org", None), // SELF, and Yuki is not here
            member(7, "sam@example.org", SAM),
        ];
        assert_eq!(
            humans_among(&members, &r),
            vec![vilago_core::HumanId("sam".into())]
        );
        let ring = ring_among(&members, &r, &agent(&r, "j1"));
        assert!(ring.is_empty(), "j1 offered itself the floor: {ring:?}");
    }
}

/// **Who counts as present, for the crossing rule** (#296).
#[cfg(test)]
mod crossing_people {
    use super::*;
    use vilago_core::crossing::{may_cross, Person};

    const YUKI: Option<&str> = Some("A0A0A0");
    const SAM: Option<&str> = Some("B0B0B0");

    fn registry() -> vilago_core::Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .key(YUKI.unwrap())
            .agent("j1")
            .key(J1.unwrap())
            .person("sam")
            .key(SAM.unwrap())
            .build()
    }

    /// j1's key, as `onboarding::add_agent` records it (#655, D7).
    const J1: Option<&str> = Some("D1D1D1");

    fn member(id: u32, addr: &str, key: Option<&str>) -> Member {
        Member {
            id: ContactId::new(id),
            addr: addr.into(),
            key: key.map(String::from),
        }
    }

    fn human(id: &str) -> Person {
        Person::Human(vilago_core::HumanId(id.into()))
    }

    /// **By their key** (#655); another key carrying their address is a
    /// stranger by that key, and no key a stranger by that address.
    #[test]
    fn a_registered_person_is_themselves() {
        let r = registry();
        assert_eq!(
            vilago_core::crossing::person_of(&r, SAM, "sam@x"),
            human("sam")
        );
        assert_eq!(
            vilago_core::crossing::person_of(&r, Some("C0C0C0"), "sam@x"),
            Person::Stranger("key:c0c0c0".into())
        );
        assert_eq!(
            vilago_core::crossing::person_of(&r, None, "sam@x"),
            Person::Stranger("sam@x".into())
        );
    }

    /// **Two keys carrying one address are two people** (deploy's review of
    /// #1194; before visitors open): the address is the sender's to choose,
    /// so a visitor writing from another stranger's address is not them, and
    /// what was said in front of that stranger doesn't cross to the visitor.
    #[test]
    fn two_keys_carrying_one_address_are_two_people() {
        let r = registry();
        let eve = vilago_core::crossing::person_of(&r, Some("AAAA 1111"), "eve@x");
        let mallory = vilago_core::crossing::person_of(&r, Some("BBBB2222"), "Eve@X");
        assert_ne!(eve, mallory);
        let yuki = human("yuki");
        let with_eve = [yuki.clone(), eve.clone()].into_iter().collect();
        let with_mallory = [yuki, mallory].into_iter().collect();
        assert!(!vilago_core::crossing::may_cross(&with_eve, &with_mallory));
        assert_eq!(
            vilago_core::crossing::person_of(&r, Some("aaaa1111"), "other@x"),
            eve,
            "the same key, however written, from any address"
        );
    }

    /// What an agent reads its person can learn: by the agent's key (D7).
    /// Another key carrying its address is a stranger by that key.
    #[test]
    fn an_agent_counts_as_its_owner() {
        assert_eq!(
            vilago_core::crossing::person_of(&registry(), J1, "j1@x"),
            human("yuki")
        );
        assert_eq!(
            vilago_core::crossing::person_of(&registry(), Some("C0C0C0"), "j1@x"),
            Person::Stranger("key:c0c0c0".into())
        );
        assert_eq!(
            vilago_core::crossing::person_of(&registry(), None, "j1@x"),
            Person::Stranger("j1@x".into())
        );
    }

    /// The third arm `humans_among` and `agents_among` do not have.
    #[test]
    fn anybody_else_is_a_stranger_by_lowercased_address() {
        assert_eq!(
            vilago_core::crossing::person_of(&registry(), None, " Friend@X "),
            Person::Stranger("friend@x".into())
        );
    }

    #[test]
    fn the_agent_itself_is_left_out() {
        let p = people_of(
            &[member(1, "j2@x", None), member(10, "yuki@x", YUKI)],
            &registry(),
        );
        assert_eq!(p, [human("yuki")].into_iter().collect());
    }

    /// **The case the first draft of the design missed**: built from
    /// `humans_among`, this group would read as `{yuki}` and the owner's 1:1
    /// would cross into it in front of the friend.
    #[test]
    fn a_group_with_an_unadmitted_friend_is_not_just_its_owner() {
        let r = registry();
        let group = people_of(
            &[member(10, "yuki@x", YUKI), member(11, "friend@x", None)],
            &r,
        );
        let one_to_one = people_of(&[member(10, "yuki@x", YUKI)], &r);
        assert!(!may_cross(&one_to_one, &group));
        assert!(may_cross(&group, &one_to_one), "the other way is fine");
    }

    /// **A memory's audience reads back as the people who were there**
    /// (#971 PR 4b): a stranger with a key, as a visitor is, is recorded by
    /// that key, as [`people_of`] names them. Recorded by address, Ann read
    /// back as `ann@x` and never matched herself here, so nothing learned in
    /// front of a visitor was recalled in front of her.
    #[test]
    fn a_recorded_audience_reads_back_as_the_people_here() {
        let r = registry();
        let members = [
            member(1, "j2@x", None),
            member(14, "j1@x", J1),
            member(10, "Yuki@X", YUKI),
            member(11, "sam@x", SAM),
            member(12, "Ann@X", Some("AAAA 1111")),
            member(13, "bob@x", None),
        ];
        let recorded = audience_among(&members, &r);
        assert_eq!(
            vilago_core::crossing::people_at(&r, &recorded),
            people_of(&members, &r),
            "{recorded:?}"
        );
    }

    /// **Only the install's agents is nobody** (Yuki, 2026-10-27): j1 alone,
    /// or with SELF, holds no person; Yuki, a stranger with a key, or one with
    /// none, is one -- and so is an agent's address on a key nobody has.
    #[test]
    fn a_chat_of_only_agents_holds_no_person() {
        let r = registry();
        let agents = [member(1, "j2@x", None), member(10, "j1@x", J1)];
        assert!(!a_person_among(&agents, &r));
        for someone in [
            member(11, "yuki@x", YUKI),
            member(12, "ann@x", Some("AAAA1111")),
            member(13, "bob@x", None),
            member(14, "j1@x", Some("C0C0C0")),
        ] {
            let mut here = agents.to_vec();
            here.push(someone.clone());
            assert!(a_person_among(&here, &r), "{someone:?}");
        }
    }

    /// **A stranger writing from a resident's or an agent's address is
    /// recorded as their key** (#971 PR 4b; its review, M3). By address they
    /// read back as Sam, or as Yuki through his agent, and what was said in
    /// front of them would cross to Sam or Yuki.
    #[test]
    fn a_stranger_carrying_a_residents_address_is_recorded_as_their_key() {
        let r = registry();
        for addr in ["sam@x", "j1@x"] {
            let recorded = audience_among(
                &[member(10, "yuki@x", YUKI), member(11, addr, Some("C0C0C0"))],
                &r,
            );
            assert_eq!(recorded, ["key:c0c0c0", "yuki@x"], "{addr}");
            assert_eq!(
                vilago_core::crossing::people_at(&r, &recorded),
                [human("yuki"), Person::Stranger("key:c0c0c0".into())]
                    .into_iter()
                    .collect(),
                "{addr}"
            );
        }
    }

    /// **What was learned in front of a visitor is recalled in front of
    /// them** (#971 PR 4b; the LLD's memory test): the label written from one
    /// reading of the room, read against the next. Another key writing from
    /// her address is somebody else and is shown none of it, nor is a sender
    /// with no key.
    #[test]
    fn what_was_learned_in_front_of_a_visitor_is_recalled_in_front_of_them() {
        let r = registry();
        let j1 = r
            .instances
            .iter()
            .find(|i| i.agent.0 == "j1")
            .expect("j1")
            .clone();
        let room = |ann: Option<&str>| {
            Presence::of(
                &[
                    member(1, "j1@x", J1),
                    member(10, "yuki@x", YUKI),
                    member(11, "ann@x", ann),
                ],
                &r,
                &j1,
                Some("g1"),
            )
        };
        let then = room(Some("AAAA1111"));
        let rec = vilago_core::memory::Record {
            id: 1,
            text: "the picnic is on saturday".into(),
            provenance: vilago_core::Provenance {
                conv: ConvId("g1".into()),
                conv_name: Some("Family".into()),
                audience: then.audience_for(&j1),
                audience_resolved: true,
                learned_at: "0".into(),
                ring: false,
            },
            replaces: None,
            forgets: None,
        };
        let recalled = |p: &Presence| vilago_core::memory::learned_in_front_of(&rec, &p.people, &r);
        assert!(recalled(&then), "{:?}", rec.provenance.audience);
        assert!(!recalled(&room(Some("BBBB2222"))), "another key");
        assert!(!recalled(&room(None)), "no key");
    }
}

/// **A turn's room is read for the phase it is for** (#349).
#[cfg(test)]
mod reading_the_room_for_a_turn {
    use super::*;
    use crate::a_real_dc_core_account::one as an_account;
    use crate::config;
    use crate::turn::take_turn_bounded;
    use crate::turn_spawned::tool_wiring;
    use crate::turn_spawned::turn_seed;
    use crate::turn_spawned::Wiring;
    use crate::turn_types::Turn;
    use std::path::PathBuf;
    use vilago_tools::Requester;

    /// Yuki's one-to-one with his agent `j1`, on a real offline account, and
    /// the state that knows them. A one-to-one rather than a group: a test
    /// group must be unencrypted to admit an address-only contact, and an
    /// unencrypted group has no grpid, so no `ConvId` reaches it.
    async fn a_room() -> (
        (deltachat::accounts::Accounts, deltachat::accounts::Accounts),
        AccountMap,
        State,
        vilago_core::Instance,
        ConvId,
        PathBuf,
    ) {
        let (accounts, ctx) = an_account().await;
        crate::dc::give_test_address(&ctx, "j1@example.org")
            .await
            .expect("an address");
        // Yuki as a key-contact, from his own account's card: people are known
        // by their key (#655), and an address-only contact is nobody.
        let (yuki_accounts, yuki_ctx) = an_account().await;
        crate::dc::give_test_address(&yuki_ctx, "yuki@example.org")
            .await
            .expect("Yuki's address");
        let card = deltachat::contact::make_vcard(&yuki_ctx, &[ContactId::SELF])
            .await
            .expect("Yuki's card");
        let yuki = *deltachat::contact::import_vcard(&ctx, &card)
            .await
            .expect("Yuki's card imported")
            .first()
            .expect("Yuki");
        ChatId::create_for_contact(&ctx, yuki)
            .await
            .expect("the 1:1");
        let conv = ConvId::direct("j1@example.org", "yuki@example.org");
        let mut st = State::default();
        let id = st.registry.add_human("yuki", "Yuki", "yuki@example.org");
        let key = own_key(&yuki_ctx).await.expect("Yuki's key");
        st.registry.note_key(&id, &key, "yuki@example.org");
        st.registry
            .add_instance(&id, "j1", ctx.get_id(), "j1@example.org");
        let inst = st
            .registry
            .instances
            .iter()
            .find(|i| i.agent.0 == "j1")
            .expect("j1")
            .clone();
        let home =
            vilago_core::test_support::scratch_root().join(format!("inroom-{}", ctx.get_id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let map: AccountMap = [(ctx.get_id(), ctx.clone())].into_iter().collect();
        ((accounts, yuki_accounts), map, st, inst, conv, home)
    }

    fn triage() -> Phase {
        Phase::Triage {
            alone: false,
            opening: false,
            answered: None,
        }
    }

    /// Triage, the note and the rows do not read the other conversations; an
    /// answer and a work turn do, because their tools include `search_room`.
    #[test]
    fn the_phases_that_read_other_rooms_are_the_ones_that_search() {
        let work = |hops| Phase::Work {
            task: vilago_core::TaskId("t1".into()),
            handed_on: true,
            hops,
            about: None,
        };
        assert!(Phase::Answer.reads_other_rooms());
        assert!(work(0).reads_other_rooms());
        assert!(work(vilago_core::HANDOFFS_BEFORE_A_PERSON).reads_other_rooms());
        assert!(!triage().reads_other_rooms());
        assert!(!Phase::Note.reads_other_rooms());
        assert!(!Phase::Rows.reads_other_rooms());
    }

    /// **Read once, then added to for the answer.** The room itself is read
    /// by `read`; the other conversations only by `for_phase`, and only for a
    /// phase that uses them.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_other_rooms_are_read_only_for_a_phase_that_uses_them() {
        let (_accounts, map, st, inst, conv, home) = a_room().await;
        let room = InRoom::read(vilago_home::here::Here::new(&home, &map, &st), &inst, &conv).await;
        assert_eq!(
            room.audience,
            Some(vec!["yuki@example.org".to_string()]),
            "the room itself was read"
        );
        assert!(room.member_of.contains(&conv), "and the agent is in it");
        assert!(room.here.is_none());
        assert!(room.ready_for(&triage()) && room.ready_for(&Phase::Note));
        assert!(!room.ready_for(&Phase::Answer));

        let for_triage = room
            .clone()
            .for_phase(&map, &st, &inst, &conv, &triage())
            .await;
        assert!(for_triage.here.is_none(), "triage does not read them");
        assert!(!for_triage.ready_for(&Phase::Answer));

        let for_answer = room
            .for_phase(&map, &st, &inst, &conv, &Phase::Answer)
            .await;
        assert!(for_answer.ready_for(&Phase::Answer));
        assert_eq!(
            for_answer.here,
            Some(
                [vilago_core::crossing::Person::Human(vilago_core::HumanId(
                    "yuki".into()
                ))]
                .into_iter()
                .collect()
            ),
            "who is here, as the crossing rule counts them"
        );
    }

    /// **The tools are handed what the room read.** `tool_wiring` is the step
    /// after `InRoom`: the ToolCtx a tool call gets carries the other
    /// conversations and who is here. `others: Vec::new()` there would compile.
    #[test]
    fn the_tools_are_handed_the_other_conversations_and_who_is_here() {
        let home = vilago_core::test_support::scratch_root().join("inroom-wiring");
        std::fs::create_dir_all(&home).unwrap();
        let others = vec![vilago_tools::OtherConv {
            conv: ConvId("elsewhere".into()),
            name: "Elsewhere".into(),
            direct: false,
            people: vec!["Yuki".into()],
            access: vilago_tools::Access::Readable { cutoff: 7 },
        }];
        let here: vilago_core::crossing::People = [vilago_core::crossing::Person::Human(
            vilago_core::HumanId("yuki".into()),
        )]
        .into_iter()
        .collect();
        let (ctx, _) = tool_wiring(Wiring {
            routed: false,
            follows: &[],
            home: &home,
            cfg: None,
            key: &InstanceKey::new("yuki", "j1"),
            conv: &ConvId("room".into()),
            conv_name: "a room",
            turn: &vilago_core::TurnId::generated("test"),
            requester: &Requester::Owner,
            unattended: false,
            audience: &None,
            asked_by: None,
            humans: &vilago_core::Humans::default(),
            member_of: &std::collections::BTreeSet::new(),
            seat_rows: None,
            check_openpgp: None,
            envoys_kept_out: &Default::default(),
            others: &others,
            here: Some(&here),
            task: None,
            seated: false,
            soul: &vilago_core::soul::Soul::Default,
            activity: std::sync::Arc::new(std::sync::Mutex::new(
                vilago_core::activity::State::armed(std::time::Instant::now(), turn_seed()),
            )),
        });
        let c = ctx();
        assert_eq!(
            c.others.iter().map(|o| o.conv.clone()).collect::<Vec<_>>(),
            vec![ConvId("elsewhere".into())]
        );
        assert_eq!(c.here, Some(here));
    }

    /// **An envoy's tools work in its notes for this chat** (#971 PR 3c): the
    /// folder its CLI works in, for a routed turn too. An agent's is its
    /// workspace.
    #[test]
    fn an_envoys_tools_work_in_its_notes_for_this_chat() {
        let home = vilago_core::test_support::scratch("envoy-wiring");
        let key = InstanceKey::new("yuki", "e1");
        let conv = ConvId("g1".into());
        for envoy in [false, true] {
            let mut humans = vilago_core::Humans::default();
            let yuki = humans.add_human("yuki", "Yuki", "yuki@x");
            humans.add_instance(&yuki, "e1", 1, "e1@x");
            if envoy {
                humans.set_instance_kind(&key, vilago_core::AgentKind::Envoy);
            }
            let (ctx, _) = tool_wiring(Wiring {
                routed: false,
                follows: &[],
                home: &home,
                cfg: None,
                key: &key,
                conv: &conv,
                conv_name: "a room",
                turn: &vilago_core::TurnId::generated("test"),
                requester: &Requester::Owner,
                unattended: false,
                audience: &None,
                asked_by: None,
                humans: &humans,
                member_of: &std::collections::BTreeSet::new(),
                seat_rows: None,
                check_openpgp: None,
                envoys_kept_out: &Default::default(),
                others: &Vec::new(),
                here: None,
                task: None,
                seated: false,
                soul: &vilago_core::soul::Soul::Default,
                activity: std::sync::Arc::new(std::sync::Mutex::new(
                    vilago_core::activity::State::armed(std::time::Instant::now(), turn_seed()),
                )),
            });
            let want = if envoy {
                crate::turn_spawned::envoy_places(&home, &key, &conv).notes
            } else {
                crate::state::instance_dir(&home, &key).join("workspace")
            };
            assert_eq!(ctx().workspace, want, "envoy {envoy}");
        }
    }

    /// **The tools read the turn's config, parsed once** (#363), not
    /// `config.toml` again for every call. The home here has no `config.toml`
    /// at all, so the toolchain can only have come from the config handed in.
    #[test]
    fn the_tools_are_handed_the_turns_config_not_a_second_read() {
        let home = vilago_core::test_support::scratch_root().join("inroom-config-once");
        let root = home.join("a-toolchain");
        std::fs::create_dir_all(&root).unwrap();
        assert!(!config::Config::path(&home).exists());
        let cfg: config::Config = toml::from_str(&format!(
            "toolchains = [{:?}]\n\n[providers.p1]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m1\"\n",
            root.display().to_string()
        ))
        .expect("a config");
        let (ctx, _) = tool_wiring(Wiring {
            routed: false,
            follows: &[],
            home: &home,
            cfg: Some(&cfg),
            key: &InstanceKey::new("yuki", "j1"),
            conv: &ConvId("room".into()),
            conv_name: "a room",
            turn: &vilago_core::TurnId::generated("test"),
            requester: &Requester::Owner,
            unattended: false,
            audience: &None,
            asked_by: None,
            humans: &vilago_core::Humans::default(),
            member_of: &std::collections::BTreeSet::new(),
            seat_rows: None,
            check_openpgp: None,
            envoys_kept_out: &Default::default(),
            others: &[],
            here: None,
            task: None,
            seated: false,
            soul: &vilago_core::soul::Soul::Default,
            activity: std::sync::Arc::new(std::sync::Mutex::new(
                vilago_core::activity::State::armed(std::time::Instant::now(), turn_seed()),
            )),
        });
        assert!(
            ctx().toolchains.contains(&root),
            "{:?} came from somewhere other than the turn's config",
            ctx().toolchains
        );
    }

    /// **A turn whose room was not read for its phase is refused**, before
    /// anything else runs, rather than answering with no other conversations
    /// and no one here.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_whose_room_was_not_read_for_it_is_refused() {
        let (_accounts, map, st, inst, conv, home) = a_room().await;
        let room = InRoom::read(vilago_home::here::Here::new(&home, &map, &st), &inst, &conv).await;
        let key = inst.key();
        let e = take_turn_bounded(Turn {
            room,
            home: &home,
            key: &key,
            conv: &conv,
            conv_name: "a room",
            turn: vilago_core::TurnId::generated("test"),
            requester: Requester::Owner,
            unattended: false,
            tail: &[],
            offer: false,
            prompt: None,
            phase: Phase::Answer,
            activity: std::sync::Arc::new(std::sync::Mutex::new(
                vilago_core::activity::State::armed(std::time::Instant::now(), turn_seed()),
            )),
        })
        .await
        .unwrap_err();
        assert!(
            format!("{e:#}").contains("without reading the conversations"),
            "{e:#}"
        );
    }
}

/// **One reading of who is here, and one rule for who may be** (#350).
#[cfg(test)]
mod who_is_here {
    use super::*;
    use crate::turn::take_turn_bounded;
    use crate::turn_spawned::turn_seed;
    use crate::turn_types::Turn;
    use crate::TURN_WINDOW;
    use vilago_core::EventKind;
    use vilago_core::Timeline;
    use vilago_tools::Requester;

    /// Yuki and Sam, one agent each, known by their keys (#655).
    fn two_people() -> vilago_core::Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .key("A0A0A0")
            .agent("j1")
            .person("sam")
            .key("B0B0B0")
            .agent("s1")
            .build()
    }

    fn agent(r: &vilago_core::Humans, who: &str) -> vilago_core::Instance {
        r.instances
            .iter()
            .find(|i| i.agent.0 == who)
            .expect("that agent")
            .clone()
    }

    /// `ContactId::new(1)` is SELF: the account that read the room.
    fn member(id: u32, addr: &str) -> Member {
        Member {
            id: ContactId::new(id),
            addr: addr.into(),
            key: None,
        }
    }

    /// A member carrying `key`, as a person's contact does (#655).
    fn keyed(id: u32, addr: &str, key: &str) -> Member {
        Member {
            key: Some(key.into()),
            ..member(id, addr)
        }
    }

    /// **The audience is everyone else from where the answerer sits**, not
    /// from where the agent that read the room sits. j1 reads the room and
    /// the walk hands the turn to s1: s1's audience names j1 and not s1.
    #[test]
    fn the_audience_is_everyone_else_from_where_the_answerer_sits() {
        let r = two_people();
        let (j1, s1) = (agent(&r, "j1"), agent(&r, "s1"));
        let read_by_j1 = Presence::of(
            &[
                member(1, "j1@x"),
                member(10, "Yuki@X"),
                member(11, "sam@x"),
                member(12, "s1@x"),
            ],
            &r,
            &j1,
            None,
        );
        assert_eq!(read_by_j1.audience_for(&j1), ["s1@x", "sam@x", "yuki@x"]);
        assert_eq!(read_by_j1.audience_for(&s1), ["j1@x", "sam@x", "yuki@x"]);
    }

    /// **One rule, with any number of people** (#655): the person must be in
    /// the room. This test used to assert the opposite for an install with one
    /// person -- that they were in every room, including one that held nobody
    /// the registry knew.
    #[test]
    fn a_person_is_here_only_when_the_room_holds_them() {
        let yuki = vilago_core::HumanId("yuki".into());
        let sam = vilago_core::HumanId("sam".into());
        assert!(!person_is_here(&[], &yuki), "a room holding nobody known");
        assert!(person_is_here(std::slice::from_ref(&yuki), &yuki));
        assert!(!person_is_here(std::slice::from_ref(&yuki), &sam));
    }

    /// **The ring and the turn read the same answer.** Sam's agent is in a
    /// room Sam is not: it is not in the ring, and the room does not admit it.
    #[test]
    fn the_ring_and_admits_agree() {
        let r = two_people();
        let j1 = agent(&r, "j1");
        let p = Presence::of(
            &[
                member(1, "j1@x"),
                keyed(10, "yuki@x", "A0A0A0"),
                member(12, "s1@x"),
            ],
            &r,
            &j1,
            None,
        );
        let ring: Vec<_> = p.agents.iter().map(|i| i.agent.0.clone()).collect();
        assert_eq!(ring, ["j1"]);
        assert!(p.admits(&vilago_core::HumanId("yuki".into())));
        assert!(!p.admits(&vilago_core::HumanId("sam".into())));
    }

    fn turn_for<'a>(
        home: &'a Path,
        key: &'a InstanceKey,
        conv: &'a ConvId,
        room: InRoom,
        tail: &'a [vilago_core::Event],
    ) -> Turn<'a> {
        Turn {
            room,
            home,
            key,
            conv,
            conv_name: "a room",
            turn: vilago_core::TurnId::generated("test"),
            requester: Requester::Owner,
            unattended: false,
            tail,
            offer: false,
            prompt: None,
            phase: Phase::Note,
            activity: std::sync::Arc::new(std::sync::Mutex::new(
                vilago_core::activity::State::armed(std::time::Instant::now(), turn_seed()),
            )),
        }
    }

    /// **A turn handed the history of a room its person is not in is
    /// refused** before anything runs; one handed none of it is not refused
    /// for that reason.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_in_a_room_its_person_is_not_in_is_refused_its_history() {
        let r = two_people();
        let (j1, s1) = (agent(&r, "j1"), agent(&r, "s1"));
        let st = State {
            registry: r.clone(),
            ..State::default()
        };
        let home = vilago_core::test_support::scratch_root().join("who-is-here-refused");
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let conv = ConvId("yukis-room".into());
        let t = Timeline::open(&home, &conv).unwrap();
        t.append(
            vilago_core::event::Actor::Person {
                address: "yuki@x".into(),
                key: None,
            },
            None,
            EventKind::Said {
                parts: vec![vilago_core::event::Part::text("hello")],
                msg: None,
                via: None,
            },
        )
        .unwrap();
        let tail = t.conversation_tail(TURN_WINDOW).unwrap();
        assert!(!tail.is_empty());
        // Yuki's room, read by j1, with Sam's agent in it and Sam not.
        let p = Presence::of(
            &[
                member(1, "j1@x"),
                keyed(10, "yuki@x", "A0A0A0"),
                member(12, "s1@x"),
            ],
            &r,
            &j1,
            None,
        );
        let none = AccountMap::new();
        let room = InRoom::from_view(&home, &none, &st.registry, &s1, &conv, Some(&p)).await;
        let key = s1.key();

        let e = take_turn_bounded(turn_for(&home, &key, &conv, room.clone(), &tail))
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains("ADR 0001 §5"), "{e:#}");

        let e = take_turn_bounded(turn_for(&home, &key, &conv, room, &[]))
            .await
            .unwrap_err();
        assert!(
            !format!("{e:#}").contains("ADR 0001 §5"),
            "a turn handed no history was refused for #123: {e:#}"
        );
    }
}

/// **One install's record of who joined a chat is not another's** (#683).
#[cfg(test)]
mod joined_by_install {
    use super::*;
    use crate::hermetic::Install;
    use deltachat::chat;

    /// Yuki says each of `texts` to `agent`, and the agent's account and its
    /// copy of the chat.
    async fn yuki_says(i: &Install, agent: &str, texts: &[&str]) -> (Context, ChatId) {
        let chat = i.one_to_one("yuki", agent).await;
        for t in texts {
            i.says("yuki", chat, t).await;
        }
        let arrived = i.deliver().await;
        let mine = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("it reached the agent")
            .chat_id;
        (i.agent(agent).1.clone(), mine)
    }

    /// Two installs whose agents hold their one-to-one with Yuki under the
    /// same account and chat ids, the second's messages later than the
    /// first's. Each install's `joined_in` reads its own chat: one index for
    /// both had the second skip every message the first had read past, and
    /// answer with the first's.
    #[tokio::test(flavor = "multi_thread")]
    async fn each_install_reads_its_own_chat() {
        let a = Install::new("joined-a", &[("yuki", &["ji1"])]).await;
        let (ctx_a, chat_a) = yuki_says(&a, "ji1", &["one", "two", "three"]).await;
        let ja = joined_in(&ctx_a, chat_a, &a.st.registry).await;
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        let b = Install::new("joined-b", &[("yuki", &["ji1"])]).await;
        let (ctx_b, chat_b) = yuki_says(&b, "ji1", &["one"]).await;
        assert_eq!(
            (ctx_a.get_id(), chat_a),
            (ctx_b.get_id(), chat_b),
            "the premise: the same account and chat ids"
        );
        let mut oldest_b = None;
        for item in chat::get_chat_msgs(&ctx_b, chat_b).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = item {
                let at = Message::load_from_db(&ctx_b, msg_id)
                    .await
                    .unwrap()
                    .get_timestamp();
                oldest_b = Some(oldest_b.map_or(at, |o: i64| o.min(at)));
            }
        }
        assert_ne!(ja.oldest, oldest_b, "the premise: the chats differ");
        let jb = joined_in(&ctx_b, chat_b, &b.st.registry).await;
        assert_eq!(jb.oldest, oldest_b, "B read A's index");
    }
}

#[cfg(test)]
mod lanes_and_peers {
    use super::*;
    use vilago_core::ConvId;

    /// **A fired job and a message must take the same lane.** A direct
    /// conversation's `ConvId` is the address pair, but a message keys its lane
    /// by `d:{account}:{chat_id}` — keying a fire on the `ConvId` would put the
    /// two walks in different lanes and let them race on the ring and the
    /// timeline.
    #[test]
    fn a_fire_and_a_message_take_the_same_lane() {
        let chat = |n: u32| deltachat::chat::ChatId::new(n);
        // A group: the grpid, whichever path asks.
        assert_eq!(
            lane_key_for("grp-1", 7, chat(12)),
            lane_key_for("grp-1", 7, chat(12))
        );
        // A 1:1: the account and the chat id, never the address pair.
        let direct = ConvId::direct("j2@x", "yuki@x");
        let grpid = if direct.is_direct() {
            ""
        } else {
            direct.0.as_str()
        };
        assert_eq!(lane_key_for(grpid, 7, chat(12)), "d:7:12");
        assert_ne!(
            lane_key_for(grpid, 7, chat(12)),
            direct.0,
            "the ConvId is not the lane key"
        );
        // **And back** (#1296, step 4): a group's lane names its group, a
        // one-to-one's nothing.
        assert_eq!(
            group_of_lane(&lane_key_for("grp-1", 7, chat(12))),
            Some(ConvId("grp-1".into()))
        );
        assert_eq!(group_of_lane(&lane_key_for(grpid, 7, chat(12))), None);
    }

    /// **An account that is not in the pair resolves to nothing.**
    ///
    /// The missing `None` arm let `schedule_fire_account` fire a 1:1 job on an
    /// agent that was not in the conversation: `reach_conv` took `lo` as the
    /// peer, which for an agent sharing a group with the other agent is its own
    /// private 1:1 with them. A job bound to one agent's chat could fire into
    /// another's.
    #[test]
    fn only_a_party_to_a_direct_conversation_resolves_it() {
        let conv = ConvId::direct("j2@x", "yuki@x");
        assert_eq!(direct_peer(&conv, "j2@x"), Some("yuki@x"));
        assert_eq!(direct_peer(&conv, "yuki@x"), Some("j2@x"));
        assert_eq!(
            direct_peer(&conv, "J2@X"),
            Some("yuki@x"),
            "case-insensitive"
        );
        assert_eq!(direct_peer(&conv, "j1@x"), None, "not a party to it");
        assert_eq!(
            direct_peer(&ConvId("grp-1".into()), "j2@x"),
            None,
            "not a direct conversation"
        );
    }
}

/// **An envoy's direct chats are never another room** (#971 PR 3b, LLD 4.3).
#[cfg(test)]
mod an_envoys_other_rooms {
    use super::*;
    use crate::hermetic::{address, Install};

    /// From a group, an ordinary agent's other rooms list its one-to-one and
    /// an envoy's don't; from the one-to-one, the group is listed for both.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoys_direct_chat_is_never_another_room() {
        for envoy in [false, true] {
            let mut i = Install::new(&format!("others-envoy-{envoy}"), &[("yuki", &["j1"])]).await;
            let dm = i.one_to_one("yuki", "j1").await;
            i.says("yuki", dm, "hello j1").await;
            let chat = i.group("yuki", "team", &["j1"]).await;
            i.says("yuki", chat, "hello team").await;
            i.deliver().await;
            if envoy {
                i.st.registry.set_instance_kind(
                    &InstanceKey::new("yuki", "j1"),
                    vilago_core::AgentKind::Envoy,
                );
            }
            let (j1, _) = i.agent("j1");
            let team = ConvId(
                crate::dc::Chat::load_from_db(i.person("yuki"), chat)
                    .await
                    .unwrap()
                    .grpid,
            );
            let direct = ConvId::direct(&address("j1"), &address("yuki"));
            let here = vilago_core::crossing::people_at(&i.st.registry, &[address("yuki")]);
            let from_team = others_for(&i.accounts, &i.st.registry, &j1, &team, Some(&here)).await;
            let listed: Vec<&ConvId> = from_team.iter().map(|o| &o.conv).collect();
            assert_eq!(
                from_team.iter().any(|o| o.conv == direct),
                !envoy,
                "envoy {envoy}: {listed:?}"
            );
            let from_dm = others_for(&i.accounts, &i.st.registry, &j1, &direct, Some(&here)).await;
            assert!(
                from_dm.iter().any(|o| o.conv == team),
                "envoy {envoy}: the group, from the one-to-one"
            );
        }
    }
}
