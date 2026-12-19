//! **An envoy's one group** (#971; Yuki, 2026-10-20: "each envoy is
//! assigned ONE outside group"). Besides it, an envoy is only in its
//! person's own groups -- them and their own agents -- and its one-to-one
//! with them. Anywhere else it reads nothing, says nothing, is offered no
//! turn and given no work, and its person is told once. Design:
//! `n9/design-dedicated.md`, approved 2026-10-21.
//!
//! **Its group is recorded here, first-wins and for life**
//! (`envoy-groups.json`): the first group with someone outside its person's
//! own that it reads in, or takes a turn in, on its own account -- never one
//! a harness send or another account's reading reaches (deploy's review of
//! #1160, I2), one with somebody the install doesn't know in it (I1), or one
//! it first saw as its person's own (design §2: one that gains an outsider
//! goes silent). Not on its `Instance`: the walk records it, and only the
//! loop writes `state.json`. An older build doesn't read this file, and its
//! envoy works in every group, as before. To give an envoy its group again,
//! remove its entry from the file.
//!
//! **A file that is there and can't be read keeps every envoy to its
//! person's own groups** (the final review's I4): nothing is claimed,
//! written or told until it can be read. Writes go through
//! `Store::update_if_parses`, which checks under the lock, where
//! `Store::update` would set the file aside and start empty.

use crate::accounts::AccountMap;
use crate::dc::ChatId;
use crate::dc::ContactId;
use crate::dc::Context;
use crate::rooms::Member;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::ConvId;
use vilago_core::HumanId;
use vilago_core::Humans;
use vilago_core::Instance;
use vilago_core::InstanceKey;

/// What a refused send says: [`crate::floor::Silent`]'s reason.
pub(crate) const NOT_ITS_GROUP: &str = "it's an envoy, and this isn't its group";

const FILE: &str = "envoy-groups.json";

/// **The group every envoy has while the store can't be read**: never a
/// group's id, so each group with someone outside is elsewhere.
const UNREADABLE: &str = "\u{0}unreadable";

/// `<home>/envoy-groups.json`: each envoy's group, by key (`yuki/e1`).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct EnvoyGroups {
    #[serde(default)]
    pub(crate) envoys: BTreeMap<String, Its>,
    /// **What this build doesn't know, kept and written back** (deploy's
    /// review of #1160, M7; as `Instance::rest`, #676).
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub(crate) rest: serde_json::Map<String, serde_json::Value>,
    /// **The group each New agent request picked** (#971 dedicated envoys,
    /// design §1), by `human/request`, for the envoy it makes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) chosen: BTreeMap<String, String>,
}

/// One envoy's record.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Its {
    /// Its group's grpid, once it has one. Never changed after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) grpid: Option<String>,
    /// The groups its person has been told it stays silent in, by grpid.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) told: BTreeSet<String>,
    /// **The groups it first saw as its person's own**, by grpid: none of
    /// them becomes its group when someone outside joins (design §2).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) own: BTreeSet<String>,
    /// What this build doesn't know, kept and written back.
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub(crate) rest: serde_json::Map<String, serde_json::Value>,
}

/// **One group a person can make an envoy for** (#971 dedicated envoys,
/// design §1): its id and name, as the adding agent's copy has them, who is
/// in it (its people, by name), and that agent, with its copy of the group.
#[derive(Clone, Debug)]
pub(crate) struct GroupChoice {
    pub(crate) conv: ConvId,
    pub(crate) name: String,
    pub(crate) people: Vec<String>,
    pub(crate) adder: InstanceKey,
    pub(crate) chat: ChatId,
}

/// **The groups `person` can make an envoy for**: each they are in where an
/// agent of theirs may add it -- an agent before an envoy, and an envoy
/// only in its own group or its person's own -- outsiders or not yet, so a
/// group made before its visitors come can be picked. **Never one with
/// somebody the install doesn't know in it** (deploy's review of #1162, I1):
/// it is silent, it could never become its group, and anyone could have
/// named it.
pub(crate) async fn groups_of(
    home: &Path,
    account: impl Fn(u32) -> Option<Context>,
    registry: &Humans,
    person: &HumanId,
) -> Vec<GroupChoice> {
    let mut agents = registry.instances_of(person);
    agents.sort_by_key(|i| registry.is_envoy(&i.key()));
    let mut out: Vec<GroupChoice> = Vec::new();
    let mut strangers: BTreeSet<ConvId> = BTreeSet::new();
    for inst in agents {
        let Some(ctx) = account(inst.account) else {
            continue;
        };
        for l in crate::rooms::all_conversations(&ctx, registry).await {
            if l.direct || strangers.contains(&l.conv) || out.iter().any(|g| g.conv == l.conv) {
                continue;
            }
            let Some(members) = crate::rooms::members_of_chat(&ctx, l.chat).await else {
                continue;
            };
            if !crate::rooms::humans_among(&members, registry).contains(person) {
                continue;
            }
            if !crate::floor::unidentified(&members, registry, l.conv.group()).is_empty() {
                strangers.insert(l.conv);
                continue;
            }
            // **The adder may speak there** (deploy's review of #1162): an
            // envoy only in its group or its person's own.
            if registry.is_envoy(&inst.key())
                && !matches!(
                    place_here(home, registry, inst, inst, &l.conv.0, &members),
                    Place::Its | Place::BackOffice
                )
            {
                continue;
            }
            out.push(GroupChoice {
                people: crate::rooms::people_names(&members, registry, l.conv.group()),
                conv: l.conv,
                name: l.name,
                adder: inst.key(),
                chat: l.chat,
            });
        }
    }
    out
}

/// **What the picker shows for each group** (deploy's review of #1162):
/// its name, and, where two share one, which of them it is and who is in it.
pub(crate) fn picker_names(choices: &[GroupChoice]) -> Vec<(String, String)> {
    choices
        .iter()
        .map(|g| {
            let same: Vec<&GroupChoice> = choices.iter().filter(|o| o.name == g.name).collect();
            let name = if same.len() > 1 {
                let k = same.iter().position(|o| o.conv == g.conv).unwrap_or(0) + 1;
                format!("{} ({k}), with {}", g.name, g.people.join(", "))
            } else {
                g.name.clone()
            };
            (g.conv.0.clone(), name)
        })
        .collect()
}

fn chosen_key(human: &HumanId, request: &str) -> String {
    format!("{}/{request}", human.0)
}

/// **The group a New agent request picked** (`agentcard::create_from_card`),
/// kept for the envoy it makes. Refused while the store can't be read,
/// checked under its lock (`Store::update_if_parses`).
pub(crate) fn choose(
    home: &Path,
    human: &HumanId,
    request: &str,
    grpid: &str,
) -> anyhow::Result<()> {
    store(home).update_if_parses(|g| {
        g.chosen
            .insert(chosen_key(human, request), grpid.to_string());
    })
}

/// The group `human`'s request `request` picked, if it picked one; `Err`
/// when the store can't be read (deploy's review of #1162, M1), so an envoy
/// isn't made as if none was picked.
pub(crate) fn chosen_for(
    home: &Path,
    human: &HumanId,
    request: Option<&str>,
) -> Result<Option<String>, String> {
    let g = read(home)?;
    Ok(request.and_then(|r| g.chosen.get(&chosen_key(human, r)).cloned()))
}

/// **A new envoy's chosen group made its group** (`questions::make_agent`,
/// as soon as it is recorded): an agent of `human`'s that may add it there
/// is found first, and only then is the group claimed, so it is never its
/// group where nobody may add it (deploy's review of #1162, M2). `Err` says
/// why it isn't its group; nothing was claimed.
pub(crate) async fn claim_chosen(
    home: &Path,
    account: impl Fn(u32) -> Option<Context>,
    registry: &Humans,
    human: &HumanId,
    key: &InstanceKey,
    grpid: &str,
) -> Result<GroupChoice, String> {
    let Some(g) = groups_of(home, &account, registry, human)
        .await
        .into_iter()
        .find(|g| g.conv.0 == grpid && g.adder != *key)
    else {
        return Err("none of your agents may add it there now".into());
    };
    match claim(home, key, grpid) {
        Ok(true) => Ok(g),
        Ok(false) => Err("it has another group".into()),
        Err(e) => Err(format!("{e:#}")),
    }
}

/// **A new envoy added to its group** by the agent [`claim_chosen`] found,
/// their cards exchanged first, as `provision::join_room` does.
pub(crate) async fn add_to_group(
    account: impl Fn(u32) -> Option<Context>,
    registry: &Humans,
    g: &GroupChoice,
    new_account: u32,
) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let inst = registry
        .instances
        .iter()
        .find(|i| i.key() == g.adder)
        .context("the agent that adds it")?;
    let actx = account(inst.account).context("the adding agent's account")?;
    let nctx = account(new_account).context("the new envoy's account")?;
    let (cid, _) = crate::dc::exchange_cards(&actx, &nctx).await?;
    let cid = cid.context("the new envoy's card held no contact")?;
    crate::dc::add_to_chat(&actx, g.chat, cid).await?;
    Ok(())
}

pub(crate) fn store(home: &Path) -> vilago_core::json::Store<EnvoyGroups> {
    vilago_core::json::Store::new(home.join(FILE))
}

/// **What the store holds**, or why it can't be read: a missing file holds
/// nothing; one that is there and doesn't parse is an error, not "nothing",
/// as `Store::load` would have it.
fn read(home: &Path) -> Result<EnvoyGroups, String> {
    let path = home.join(FILE);
    match std::fs::read(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(EnvoyGroups::default()),
        Err(e) => Err(format!("{} can't be read: {e}", path.display())),
        Ok(b) => {
            serde_json::from_slice(&b).map_err(|e| format!("{} can't be read: {e}", path.display()))
        }
    }
}

/// `key`'s record: its group and the groups it first saw as its person's
/// own. Unreadable, it has a group that is none of them.
fn record_of(home: &Path, key: &InstanceKey) -> (Option<String>, BTreeSet<String>) {
    match read(home) {
        Ok(g) => match g.envoys.get(&key.to_string()) {
            Some(i) => (i.grpid.clone(), i.own.clone()),
            None => (None, BTreeSet::new()),
        },
        Err(why) => {
            crate::once::say_once(
                home,
                format!("vilago: {why}; every envoy keeps to its person's own groups meanwhile"),
            );
            (Some(UNREADABLE.to_string()), BTreeSet::new())
        }
    }
}

/// `key`'s group, if it has one.
pub(crate) fn its_group(home: &Path, key: &InstanceKey) -> Option<String> {
    record_of(home, key).0
}

/// **`grpid` becomes `key`'s group if it has none**, under the store's
/// lock: whether it is its group now. Refused while the store can't be
/// read.
pub(crate) fn claim(home: &Path, key: &InstanceKey, grpid: &str) -> anyhow::Result<bool> {
    store(home).update_if_parses(|g| {
        let its = g.envoys.entry(key.to_string()).or_default();
        match &its.grpid {
            Some(have) => have == grpid,
            None => {
                its.grpid = Some(grpid.to_string());
                true
            }
        }
    })
}

/// **`grpid` was its person's own when `key` first saw it**: recorded once,
/// and never while the store can't be read. Best effort: unrecorded, a group
/// that gains an outsider can become its group, as before.
fn remember_own(home: &Path, key: &InstanceKey, grpid: &str) {
    if record_of(home, key).1.contains(grpid) {
        return;
    }
    let kept = store(home).update_if_parses(|g| {
        g.envoys
            .entry(key.to_string())
            .or_default()
            .own
            .insert(grpid.to_string())
    });
    if let Err(e) = kept {
        eprintln!("vilago: {key}'s own group {grpid} could not be recorded: {e:#}");
    }
}

/// Where an envoy is, in one group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// Its group, whoever is in it.
    Its,
    /// Only its person and their own agents: a back-office group.
    BackOffice,
    /// Someone outside, and it has no group yet: this can become it.
    Unassigned,
    /// Someone outside, and its group is another.
    Elsewhere,
}

/// **Whether a group is `person`'s own, a personal group** (#1644): every
/// member, by key, is `person` or one of their own agents, from `members` as
/// `reader`'s account read them (SELF is `reader`). Another person, another
/// person's agent, or a member this install doesn't know makes it not.
///
/// **The one test of "personal"**: an envoy's back office ([`place`]) is
/// decided by it, and a personal group's card and share folder by it with no
/// envoy in the group (`turn_spawned::share_opens`; Yuki, 2026-11-20), so
/// they can't disagree about a group.
pub(crate) fn personal(
    registry: &Humans,
    person: &HumanId,
    reader: &Instance,
    members: &[Member],
) -> bool {
    let own = |m: &Member| {
        if m.id == ContactId::SELF {
            return reader.human == *person;
        }
        let key = m.key.as_deref();
        registry.human_by_key(key).is_some_and(|h| h.id == *person)
            || registry
                .instance_by_key(key)
                .is_some_and(|i| i.human == *person)
    };
    members.iter().all(own)
}

/// **Where `envoy` is in the group `grpid`**, from `members` as `reader`'s
/// account read them (SELF is `reader`). Someone outside is anyone but
/// `envoy`'s person and their own agents, by key: another person, another
/// person's agent, or someone this install doesn't know.
pub(crate) fn place(
    registry: &Humans,
    envoy: &Instance,
    reader: &Instance,
    its: Option<&str>,
    grpid: &str,
    members: &[Member],
) -> Place {
    if !grpid.is_empty() && its == Some(grpid) {
        return Place::Its;
    }
    if personal(registry, &envoy.human, reader, members) {
        return Place::BackOffice;
    }
    match its {
        None => Place::Unassigned,
        Some(_) => Place::Elsewhere,
    }
}

/// **[`place`], with its record read from `home`**: a group it first saw as
/// its person's own is elsewhere, not unassigned, once someone outside is
/// in it.
pub(crate) fn place_here(
    home: &Path,
    registry: &Humans,
    envoy: &Instance,
    reader: &Instance,
    grpid: &str,
    members: &[Member],
) -> Place {
    let (its, own) = record_of(home, &envoy.key());
    match place(registry, envoy, reader, its.as_deref(), grpid, members) {
        Place::Unassigned if own.contains(grpid) => Place::Elsewhere,
        p => p,
    }
}

/// **Where `inst`, an envoy, is in the group `grpid`, on its own account**:
/// a group of its person's own is remembered as one, and, where it reads or
/// takes a turn (`may_claim`), its first outside group is claimed, unless
/// somebody there is unknown. `Err` when the claim couldn't be written.
fn settle(
    home: &Path,
    registry: &Humans,
    inst: &Instance,
    grpid: &str,
    members: &[Member],
    may_claim: bool,
) -> Result<Place, String> {
    let key = inst.key();
    match place_here(home, registry, inst, inst, grpid, members) {
        Place::BackOffice => {
            remember_own(home, &key, grpid);
            Ok(Place::BackOffice)
        }
        // **Never a stranger's group** (deploy's review of #1160, I1): a
        // group with somebody the install doesn't know in it is silent, and
        // they could have made it.
        Place::Unassigned
            if !may_claim
                || !crate::floor::unidentified(members, registry, Some(grpid)).is_empty() =>
        {
            Ok(Place::Unassigned)
        }
        Place::Unassigned => match claim(home, &key, grpid) {
            Ok(true) => Ok(Place::Its),
            Ok(false) => Ok(Place::Elsewhere),
            Err(e) => Err(format!("{e:#}")),
        },
        p => Ok(p),
    }
}

/// **Whether `ctx`'s agent may speak in the group `grpid`, as an envoy**,
/// or why not (`floor::may_speak`). **A send claims nothing** (deploy's
/// review of #1160, I2): every send passes here, the harness's own -- a
/// card's update -- too, so a group with no claim yet is refused; its own
/// read or turn there claims it first. A group it isn't in is passed on, so
/// `envoy_job::show_if_due` forgets its Job was shown there (#1143's 7a).
/// Nothing for an agent.
pub(crate) fn may_speak_here(
    home: &Path,
    registry: &Humans,
    ctx: &Context,
    grpid: &str,
    members: &[Member],
) -> Option<&'static str> {
    let inst = registry
        .instances
        .iter()
        .find(|i| i.account == ctx.get_id())?;
    let key = inst.key();
    if !registry.is_envoy(&key) {
        return None;
    }
    if grpid.is_empty() {
        return Some(NOT_ITS_GROUP);
    }
    if !members.iter().any(|m| m.id == ContactId::SELF) {
        return None;
    }
    match settle(home, registry, inst, grpid, members, false) {
        Ok(Place::Its | Place::BackOffice) => None,
        Ok(_) => Some(NOT_ITS_GROUP),
        Err(e) => {
            eprintln!("vilago: {key}'s group could not be recorded: {e}");
            Some("its group can't be recorded")
        }
    }
}

/// **What `inst`, an envoy, does with a message in the group `chat`** on its
/// own account (`renewal::on_message`): `None` to read it, else why not.
/// Its first outside group becomes its group, on a message from someone the
/// install knows (`may_claim`; never a member-added or -removed line); in
/// another it reads nothing, and its person is told once. A group it is no
/// longer in is left to the rules before it, and claims nothing.
pub(crate) async fn on_arrival(
    home: &Path,
    registry: &Humans,
    ctx: &Context,
    inst: &Instance,
    chat: ChatId,
    grpid: &str,
    may_claim: bool,
) -> Option<String> {
    let key = inst.key();
    let Some(members) = crate::rooms::members_of_chat(ctx, chat).await else {
        return Some(
            "who is in this group couldn't be read, so whether it is this envoy's group is \
             unknown -- refused rather than assumed"
                .into(),
        );
    };
    if !members.iter().any(|m| m.id == ContactId::SELF) {
        return None;
    }
    let refused = Some(format!(
        "{key} is an envoy, and works only in its own group and in {}'s own (#971)",
        inst.human.0
    ));
    if grpid.is_empty() {
        return refused;
    }
    match settle(home, registry, inst, grpid, &members, may_claim) {
        Ok(Place::Its | Place::BackOffice) => None,
        // Somebody here isn't known: not its group, and the room is silent
        // and said so already (#971 §1).
        Ok(Place::Unassigned) => Some(format!(
            "{key} is an envoy with no group yet; a group becomes its group on a message from \
             someone the install knows, with nobody it doesn't know in it (#971)"
        )),
        Ok(_) => {
            tell_once(home, registry, ctx, inst, chat, grpid).await;
            refused
        }
        Err(e) => Some(format!(
            "its group couldn't be recorded, so it read nothing here: {e}"
        )),
    }
}

/// **Its person is told once that it stays silent in `grpid`**, by the envoy
/// in their one-to-one, with Yuki's words (design §2). Recorded before it is
/// said, so two copies don't both say it; a failed send is forgotten, and the
/// next message tries again. A record that can't be written is said once a
/// run; while the store can't be read, nothing is said.
async fn tell_once(
    home: &Path,
    registry: &Humans,
    ctx: &Context,
    inst: &Instance,
    chat: ChatId,
    grpid: &str,
) {
    let key = inst.key();
    // **Nothing while the store can't be read** (deploy's review of #1160,
    // I7): every outside group, its own too, reads as elsewhere then.
    if read(home).is_err() {
        return;
    }
    let first = store(home)
        .update_if_parses(|g| {
            g.envoys
                .entry(key.to_string())
                .or_default()
                .told
                .insert(grpid.to_string())
        })
        .map_err(|e| format!("{e:#}"));
    let recorded = match first {
        Ok(false) => return,
        Ok(true) => true,
        Err(e) => {
            eprintln!("vilago: who was told about {key} could not be recorded: {e}");
            let at = (home.to_path_buf(), key.to_string(), grpid.to_string());
            if !told_this_run(home)
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(at)
            {
                return;
            }
            false
        }
    };
    let here = group_name(ctx, chat).await;
    let its = match its_group(home, &key) {
        Some(g) => match crate::rooms::find_by_grpid(ctx, &g).await {
            Ok(Some(c)) => group_name(ctx, c).await,
            _ => "its own group".to_string(),
        },
        None => "its own group".to_string(),
    };
    let text = format!(
        "{} only works in {its}, so it's staying silent in {here}. Remove it there.",
        registry.shown(&inst.agent)
    );
    if let Err(e) = crate::questions::post_question(ctx, registry, &key, &text).await {
        eprintln!("vilago: {key} could not tell its person it is silent in {grpid}: {e:#}");
        if recorded {
            let forgot = store(home).update_if_parses(|g| {
                if let Some(i) = g.envoys.get_mut(&key.to_string()) {
                    i.told.remove(grpid);
                }
            });
            if let Err(e) = forgot {
                eprintln!("vilago: {key}'s untold notice could not be forgotten: {e:#}");
            }
        }
    }
}

/// A group's name as `ctx`'s copy has it, on one line.
async fn group_name(ctx: &Context, chat: ChatId) -> String {
    match crate::dc::chat(ctx, chat).await {
        Ok(c) => vilago_core::text::one_line(c.get_name(), vilago_core::invites::MAX_NAME_CHARS),
        Err(_) => "a group".to_string(),
    }
}

/// **This module's state, the install's** (#1669, step 4 of #1661): what were statics keyed
/// by home, each read through its install now, its key as before.
#[derive(Default)]
#[allow(clippy::type_complexity)]
struct EnvoyGroupState {
    /// [`told_this_run`].
    told_this_run: std::sync::Mutex<BTreeSet<(PathBuf, String, String)>>,
}

/// `home`'s [`EnvoyGroupState`].
fn state(home: &std::path::Path) -> &'static EnvoyGroupState {
    vilago_core::install::Install::of(home).get::<EnvoyGroupState>()
}

/// Notices said this run whose record couldn't be written, by home, envoy
/// and group.
fn told_this_run(home: &Path) -> &'static std::sync::Mutex<BTreeSet<(PathBuf, String, String)>> {
    &state(home).told_this_run
}

/// **Whether `agent` is offered turns in the group `grpid`**, from
/// `members` as `reader`'s account read them (`rooms::presence`). An agent
/// always; an envoy unless the group is elsewhere for it. No claim here:
/// this is another account's reading.
pub(crate) fn takes_turns_here(
    home: &Path,
    registry: &Humans,
    agent: &Instance,
    reader: &Instance,
    grpid: &str,
    members: &[Member],
) -> bool {
    !registry.is_envoy(&agent.key())
        || place_here(home, registry, agent, reader, grpid, members) != Place::Elsewhere
}

/// **Why `inst`, an envoy, does no work in `chat`** on its own account
/// (`work::held_by_silence`, `work::envoy_away`, a next step): a group it
/// isn't for. Its first outside group is claimed by reading or speaking
/// there, not by work, so one with no group yet is not kept out.
pub(crate) async fn kept_out(
    ctx: &Context,
    registry: &Humans,
    inst: &Instance,
    chat: ChatId,
) -> Option<&'static str> {
    if !registry.is_envoy(&inst.key()) {
        return None;
    }
    let Some(home) = crate::floor::home_of(ctx) else {
        return Some(NOT_ITS_GROUP);
    };
    let Ok(c) = crate::dc::chat(ctx, chat).await else {
        return Some(NOT_ITS_GROUP);
    };
    if c.get_type() == crate::dc::Chattype::Single {
        return None;
    }
    let Some(members) = crate::rooms::members_of_chat(ctx, chat).await else {
        return Some(NOT_ITS_GROUP);
    };
    match place_here(&home, registry, inst, inst, &c.grpid, &members) {
        Place::Elsewhere => Some(NOT_ITS_GROUP),
        _ => None,
    }
}

/// **Whether `inst`, an envoy, is kept out of the room `conv`** (a next
/// step's round and turn, the final review's I3): [`kept_out`] on its own
/// copy. A one-to-one, a pair's row, or a group not on its account isn't
/// this rule's; one that can't be reached is kept out.
pub(crate) async fn kept_out_of(
    accounts: &AccountMap,
    registry: &Humans,
    inst: &Instance,
    conv: &ConvId,
) -> bool {
    if conv.is_direct() || conv.people().is_some() || !registry.is_envoy(&inst.key()) {
        return false;
    }
    let Some(ctx) = accounts.get(&inst.account) else {
        return true;
    };
    match crate::rooms::reach_conv(ctx, registry, conv).await {
        Ok(Some(chat)) => kept_out(ctx, registry, inst, chat).await.is_some(),
        Ok(None) => false,
        Err(_) => true,
    }
}

/// **Whether the tick should leave `inst`, an envoy with no group yet, out
/// of `chat`** (`envoy_job::on_tick`; the final review's I2): a group with
/// someone outside that it hasn't read or spoken in. Showing its Job there
/// would claim it, so its group would be the tick's pick, not its own.
pub(crate) async fn not_yet_its(
    ctx: &Context,
    registry: &Humans,
    inst: &Instance,
    chat: ChatId,
) -> bool {
    let Some(home) = crate::floor::home_of(ctx) else {
        return false;
    };
    if !registry.is_envoy(&inst.key()) || its_group(&home, &inst.key()).is_some() {
        return false;
    }
    let Ok(c) = crate::dc::chat(ctx, chat).await else {
        return true;
    };
    let Some(members) = crate::rooms::members_of_chat(ctx, chat).await else {
        return true;
    };
    place_here(&home, registry, inst, inst, &c.grpid, &members) == Place::Unassigned
}

/// **Whether `key`, put in a group with someone outside, is left out of
/// it** (`groups::make_one`, `ask_the_others_in`, `add_one`): an envoy whose
/// group is another. `grpid` is the group's, once it has one. One with no
/// group yet goes in, and the group becomes its group when it reads there.
pub(crate) fn left_out(
    home: &Path,
    registry: &Humans,
    key: &InstanceKey,
    grpid: Option<&str>,
) -> bool {
    registry.is_envoy(key) && its_group(home, key).is_some_and(|its| grpid != Some(its.as_str()))
}

/// **Why `inst`, an envoy, takes no turn in `conv`**, or `None` (deploy's
/// review of #1160, I4): one check at the start of every turn, whatever
/// started it (`rooms::InRoom`, read by `turn::take_turn_bounded`), as #123's
/// is. On its own account: its group, or its person's own, or its first
/// outside group, claimed here as a read claims it. Any other group, one it
/// isn't in, and one whose members can't be read, are refused. A one-to-one
/// and a pair's row aren't this rule's.
pub(crate) async fn turn_refusal(
    home: &Path,
    accounts: &AccountMap,
    registry: &Humans,
    inst: &Instance,
    conv: &ConvId,
) -> Option<String> {
    if conv.is_direct() || conv.people().is_some() || !registry.is_envoy(&inst.key()) {
        return None;
    }
    let Some(ctx) = accounts.get(&inst.account) else {
        return Some("its account isn't here".into());
    };
    let chat = match crate::rooms::reach_conv(ctx, registry, conv).await {
        Ok(Some(chat)) => chat,
        Ok(None) => return Some("it isn't in this group".into()),
        Err(e) => return Some(format!("this group couldn't be read: {e:#}")),
    };
    let Some(members) = crate::rooms::members_of_chat(ctx, chat).await else {
        return Some("who is in this group couldn't be read".into());
    };
    if !members.iter().any(|m| m.id == ContactId::SELF) {
        return Some("it isn't in this group".into());
    }
    match settle(home, registry, inst, &conv.0, &members, true) {
        Ok(Place::Its | Place::BackOffice) => None,
        Ok(Place::Unassigned) => Some(
            "somebody in this group isn't on this install, so it can't become its group".into(),
        ),
        Ok(Place::Elsewhere) => Some(NOT_ITS_GROUP.into()),
        Err(e) => Some(format!("its group couldn't be recorded: {e}")),
    }
}

/// **The conversations an envoy's turn may count as its own** (deploy's
/// review of #1160, I3): of `member_of`, its one-to-ones and pairs' rows,
/// and the groups that are its group or its person's own, on its own
/// account. What it lists, acts on and is told about follows
/// (`ToolCtx::member_of`, `Viewer::Agent`). An agent's are all of them.
pub(crate) async fn its_member_of(
    home: &Path,
    accounts: &AccountMap,
    registry: &Humans,
    inst: &Instance,
    member_of: std::collections::BTreeSet<ConvId>,
) -> std::collections::BTreeSet<ConvId> {
    if !registry.is_envoy(&inst.key()) {
        return member_of;
    }
    let Some(ctx) = accounts.get(&inst.account) else {
        return member_of
            .into_iter()
            .filter(|c| c.is_direct() || c.people().is_some())
            .collect();
    };
    let mut out = std::collections::BTreeSet::new();
    for c in member_of {
        if c.is_direct() || c.people().is_some() {
            out.insert(c);
            continue;
        }
        let Ok(Some(chat)) = crate::rooms::reach_conv(ctx, registry, &c).await else {
            continue;
        };
        let Some(members) = crate::rooms::members_of_chat(ctx, chat).await else {
            continue;
        };
        if matches!(
            place_here(home, registry, inst, inst, &c.0, &members),
            Place::Its | Place::BackOffice
        ) {
            out.insert(c);
        }
    }
    out
}

/// **The install's envoys that are given no work in `conv`** (deploy's
/// review of #1160, I3), from `members` as `reader`'s account read them:
/// each whose group is another, that has none yet, or that isn't in it. `assign_task` and
/// `take_on` refuse them (`ToolCtx::envoys_kept_out`). None in a one-to-one.
pub(crate) fn envoys_kept_out(
    home: &Path,
    registry: &Humans,
    reader: &Instance,
    conv: &ConvId,
    members: &[Member],
) -> std::collections::BTreeSet<InstanceKey> {
    if conv.is_direct() || conv.people().is_some() {
        return std::collections::BTreeSet::new();
    }
    registry
        .instances
        .iter()
        .filter(|i| registry.is_envoy(&i.key()))
        .filter(|i| {
            // **Or one that isn't in it** (deploy's second pass on #1160):
            // it works a group's task in that group.
            let here = members.iter().any(|m| {
                if m.id == ContactId::SELF {
                    reader.key() == i.key()
                } else {
                    registry
                        .instance_by_key(m.key.as_deref())
                        .is_some_and(|x| x.key() == i.key())
                }
            });
            !here
                || matches!(
                    place_here(home, registry, i, reader, &conv.0, members),
                    Place::Unassigned | Place::Elsewhere
                )
        })
        .map(|i| i.key())
        .collect()
}

/// **Whether `inst` may post the card in `conv`** (deploy's review of
/// #1160, I2): any agent; an envoy only in its group or its person's own,
/// read on its own account and never claimed, so a card's updates are never
/// what decides its group, nor refused once it is decided.
pub(crate) async fn may_post_in(
    home: &Path,
    accounts: &AccountMap,
    registry: &Humans,
    inst: &Instance,
    conv: &ConvId,
) -> bool {
    // **An agent that watches a group posts nothing in it** (#1987): a card it
    // holds there moves off it, as an envoy's does, and a new one skips it.
    // Left on it, every update would be refused at the gate and the group's
    // Board would freeze for everyone.
    if !conv.is_direct()
        && conv.people().is_none()
        && crate::observing::watching_instance(home, inst, &conv.0)
    {
        return false;
    }
    if conv.is_direct() || conv.people().is_some() || !registry.is_envoy(&inst.key()) {
        return true;
    }
    let Some(ctx) = accounts.get(&inst.account) else {
        return false;
    };
    let Ok(Some(chat)) = crate::rooms::reach_conv(ctx, registry, conv).await else {
        return false;
    };
    let Some(members) = crate::rooms::members_of_chat(ctx, chat).await else {
        return false;
    };
    matches!(
        place_here(home, registry, inst, inst, &conv.0, &members),
        Place::Its | Place::BackOffice
    )
}

/// `key`'s group, or why the store can't be read: what its name and picture
/// are drawn from (`names_follow`, `badge::reconcile_one`), each kept as it
/// is while the store can't be read (deploy's review of #1163, M4).
pub(crate) fn known_group(home: &Path, key: &InstanceKey) -> Result<Option<String>, String> {
    Ok(read(home)?
        .envoys
        .get(&key.to_string())
        .and_then(|i| i.grpid.clone()))
}

/// **An envoy's name, from its group's** (design §3; Yuki, 2026-10-21: "e3 -
/// Trip envoy (Yuki)", shown as "Trip envoy (Yuki) - e3" since #1299): `Trip
/// envoy (Yuki)`, the group's part clipped with "…" so the whole is at most
/// [`vilago_core::edits::MAX_NAME_CHARS`], and only [`group_part`] of the
/// group's name. "envoy (Yuki)" when none of it is left (deploy's review of
/// #1163). Without its person when that leaves too little room.
pub(crate) fn envoy_name(group: &str, person: &str) -> Option<String> {
    use unicode_normalization::char::is_combining_mark;
    // Its person's name is a resident's own, on one line, with no `@` or
    // `·` (`edits::check_name`), nor a format character (PR 3's review, M7).
    let person = vilago_core::text::one_line(person, 400)
        .chars()
        .map(|c| {
            if c == '@' || c == '·' || vilago_core::attach::is_control_or_format(c) {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let group = group_part(group);
    let max = vilago_core::edits::MAX_NAME_CHARS;
    let with = format!(" envoy ({person})");
    let tail = if person.is_empty() || with.chars().count() + 4 > max {
        " envoy".to_string()
    } else {
        with
    };
    let name = if !group.chars().any(char::is_alphanumeric) {
        tail.trim_start().to_string()
    } else {
        let room = max - tail.chars().count();
        let chars: Vec<char> = group.chars().collect();
        let g = if chars.len() <= room {
            group
        } else {
            // Never between a letter and its mark.
            let mut n = room - 1;
            while n > 0 && is_combining_mark(chars[n]) {
                n -= 1;
            }
            let cut: String = chars[..n].iter().collect();
            format!("{}…", cut.trim_end())
        };
        format!("{g}{tail}")
    };
    vilago_core::edits::check_name(&name).ok()?;
    Some(name)
}

/// **What of a group's name an envoy's name keeps** (deploy's review of
/// #1163, I3 and M5): any member, outsiders too, names the group, and the
/// name is in every one of its person's agents' prompts. So, after NFC:
/// letters and digits, each with one combining mark at most; spaces; and
/// `- ' . , &`, with no `-` standing alone. Letters that show as blank are
/// left out, and anything else is a space, the spaces then collapsed.
fn group_part(name: &str) -> String {
    use unicode_normalization::char::is_combining_mark;
    use unicode_normalization::UnicodeNormalization as _;
    const BLANK: [char; 4] = ['\u{3164}', '\u{115F}', '\u{1160}', '\u{FFA0}'];
    let mut out = String::new();
    // Whether the last kept is a letter or digit with no mark yet.
    let mut bare = false;
    for c in name.nfc() {
        if is_combining_mark(c) {
            if bare {
                out.push(c);
            }
            bare = false;
        } else if c.is_alphanumeric() && !BLANK.contains(&c) {
            out.push(c);
            bare = true;
        } else if matches!(c, '-' | '\'' | '.' | ',' | '&') {
            out.push(c);
            bare = false;
        } else {
            out.push(' ');
            bare = false;
        }
    }
    // **No " - " either** (deploy's second pass on #1163): a name given
    // without its serial is split there to find an agent, so "j1 - Unu",
    // as names were shown before #1299 and are still read, would find Yuki's
    // j1. A hyphen in a word stays.
    out.split_whitespace()
        .filter(|w| *w != "-")
        .collect::<Vec<_>>()
        .join(" ")
}

/// **Each envoy's name follows its group** (design §3), on the housekeeping
/// tick, from the loop, which alone writes `state.json`: its registry name
/// from its own copy of its group and its person's name, saved once for
/// all, then its account named. One with no group keeps its own. Names that
/// can't be saved are tried again on the next tick.
pub(crate) async fn names_follow(
    home: &Path,
    accounts: &AccountMap,
    st: &mut std::sync::Arc<crate::state::State>,
) {
    let mut renames: Vec<(InstanceKey, String)> = Vec::new();
    for inst in &st.registry.instances {
        let key = inst.key();
        if !st.registry.is_envoy(&key) {
            continue;
        }
        let Ok(Some(grpid)) = known_group(home, &key) else {
            continue;
        };
        let Some(ctx) = accounts.get(&inst.account) else {
            continue;
        };
        let Ok(Some(chat)) = crate::rooms::find_by_grpid(ctx, &grpid).await else {
            continue;
        };
        let Ok(c) = crate::dc::chat(ctx, chat).await else {
            continue;
        };
        let person = crate::reviews::owner_of(&st.registry, &inst.human);
        let Some(name) = envoy_name(c.get_name(), &person) else {
            continue;
        };
        // **Against what `rename` would keep** (deploy's review of #1299,
        // B1): it takes the envoy's serial out, so "J5 trip envoy (Yuki)" is
        // saved as "trip envoy (Yuki)" and never equals the name it came from;
        // and any other agent's (#1301), so "Trip j1" can't make it read as
        // j1.
        if inst.name != st.registry.name_kept(&key.agent, &name) {
            renames.push((key, name));
        }
    }
    // **Copied only with something to rename** (deploy's review of #1163,
    // M6): the loop's state is shared, and this runs on every tick.
    if renames.is_empty() {
        return;
    }
    let mut next = (**st).clone();
    for (key, name) in &renames {
        next.registry.rename(&key.agent, Some(name.clone()));
    }
    if let Err(e) = crate::state::save_state(home, &next) {
        eprintln!(
            "vilago: envoys' names couldn't be saved, so they follow their groups on the next \
             tick: {e:#}"
        );
        return;
    }
    *st = std::sync::Arc::new(next);
    for (key, _) in renames {
        let Some(inst) = st.registry.instances.iter().find(|i| i.key() == key) else {
            continue;
        };
        let Some(ctx) = accounts.get(&inst.account) else {
            continue;
        };
        if let Err(e) = crate::names::name_account(ctx, &st.registry, inst).await {
            eprintln!("vilago: {key}'s account wasn't renamed: {e:#}");
        }
        println!(
            "vilago: {key} is {} now, after its group",
            st.registry.shown(&key.agent)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hermetic::Install;
    use crate::hermetic::Says;
    use crate::state::save_state;
    use std::sync::Arc;
    use vilago_core::ConvId;
    use vilago_core::EventKind;
    use vilago_core::Timeline;

    const YUKI: &str = "A0A0A0";
    const SAM: &str = "B0B0B0";
    const J1: &str = "D1D1D1";
    const E1: &str = "D2D2D2";
    const S1: &str = "E1E1E1";

    /// Yuki with j1 and his envoy e1; Sam with s1. Everybody by key.
    fn reg() -> Humans {
        let mut r = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .at("yuki@example.org")
            .key(YUKI)
            .agent("j1")
            .at("j1@example.org")
            .key(J1)
            .agent("e1")
            .at("e1@example.org")
            .key(E1)
            .person("sam")
            .at("sam@example.org")
            .key(SAM)
            .agent("s1")
            .at("s1@example.org")
            .key(S1)
            .build();
        r.set_instance_kind(
            &InstanceKey::new("yuki", "e1"),
            vilago_core::AgentKind::Envoy,
        );
        r
    }

    fn inst(r: &Humans, agent: &str) -> Instance {
        r.instances
            .iter()
            .find(|i| i.agent.0 == agent)
            .unwrap()
            .clone()
    }

    fn m(id: u32, key: Option<&str>) -> Member {
        Member {
            id: ContactId::new(id),
            addr: format!("{id}@example.org"),
            key: key.map(String::from),
        }
    }

    /// SELF, the account that read the members.
    fn me() -> Member {
        m(1, None)
    }

    /// **Where an envoy is** (#971 dedicated envoys): its group whoever is
    /// there; its person's own group; else a group with someone outside,
    /// which is its first if it has none, and elsewhere if it has one.
    #[test]
    fn an_envoys_place_is_its_group_its_persons_own_or_elsewhere() {
        let r = reg();
        let (e1, j1, s1) = (inst(&r, "e1"), inst(&r, "j1"), inst(&r, "s1"));
        assert_eq!(ContactId::new(1), ContactId::SELF);
        let own = [me(), m(10, Some(YUKI)), m(11, Some(J1))];
        let outside = [me(), m(10, Some(YUKI)), m(12, Some(SAM))];
        let unknown = [me(), m(10, Some(YUKI)), m(13, None)];
        assert_eq!(place(&r, &e1, &e1, None, "g", &own), Place::BackOffice);
        assert_eq!(place(&r, &e1, &e1, Some("t"), "g", &own), Place::BackOffice);
        assert_eq!(place(&r, &e1, &e1, None, "g", &outside), Place::Unassigned);
        assert_eq!(
            place(&r, &e1, &e1, Some("t"), "g", &outside),
            Place::Elsewhere
        );
        assert_eq!(place(&r, &e1, &e1, Some("g"), "g", &outside), Place::Its);
        assert_eq!(
            place(&r, &e1, &e1, Some("t"), "g", &unknown),
            Place::Elsewhere
        );
        // Read from j1's account, e1 is a member by its key and j1 is SELF.
        let seen_by_j1 = [me(), m(10, Some(YUKI)), m(14, Some(E1))];
        assert_eq!(
            place(&r, &e1, &j1, Some("t"), "g", &seen_by_j1),
            Place::BackOffice
        );
        // Read from s1's: SELF is Sam's agent, so someone outside.
        assert_eq!(
            place(&r, &e1, &s1, Some("t"), "g", &seen_by_j1),
            Place::Elsewhere
        );
    }

    /// **First wins, for life**: a second group is refused, the first
    /// asked again is still its group.
    #[test]
    fn claim_is_first_wins() {
        let home = vilago_core::test_support::scratch("envoy-group-claim");
        let e1 = InstanceKey::new("yuki", "e1");
        assert_eq!(its_group(&home, &e1), None);
        assert!(claim(&home, &e1, "trip").unwrap());
        assert!(claim(&home, &e1, "trip").unwrap());
        assert!(!claim(&home, &e1, "hikes").unwrap());
        assert_eq!(its_group(&home, &e1).as_deref(), Some("trip"));
    }

    /// Yuki with j1 and his envoy e1; Sam with s1. Agents answer "noted".
    async fn yukis_envoy(tag: &str) -> Install {
        let mut i = Install::new(tag, &[("yuki", &["j1", "e1"]), ("sam", &["s1"])]).await;
        for x in
            i.st.registry
                .instances
                .iter_mut()
                .filter(|x| x.agent.0 == "e1")
        {
            x.kind = vilago_core::AgentKind::Envoy;
        }
        save_state(&i.home, &i.st).unwrap();
        i.answer_with(|_, _| {
            Arc::new(Says::new("noted")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        i
    }

    fn e1_key() -> InstanceKey {
        InstanceKey::new("yuki", "e1")
    }

    /// Yuki says `text` in `group`, and everything that arrives is walked.
    async fn yuki_says(i: &Install, group: ChatId, text: &str) {
        i.says("yuki", group, text).await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
    }

    async fn grpid_of(i: &Install, group: ChatId) -> String {
        crate::dc::chat(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid
    }

    /// e1's copy of the group `grpid`.
    async fn on_e1(i: &Install, grpid: &str) -> ChatId {
        let (_, e1) = i.agent("e1");
        crate::rooms::find_by_grpid(&e1, grpid)
            .await
            .unwrap()
            .expect("e1 has the group")
    }

    /// What Yuki's chat with e1 says about staying silent.
    async fn told_yuki(i: &Install) -> Vec<String> {
        let dm = i.one_to_one("yuki", "e1").await;
        i.deliver().await;
        i.texts("yuki", dm)
            .await
            .into_iter()
            .filter(|t| t.contains("staying silent"))
            .collect()
    }

    fn refused_reads(i: &Install, grpid: &str) -> usize {
        Timeline::open(&i.home, &ConvId(grpid.into()))
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| {
                matches!(&e.kind, EventKind::Decision { what, reason }
                    if what == "yuki/e1 did not read this message" && reason.contains("envoy"))
            })
            .count()
    }

    /// Yuki's contact for `who`.
    async fn yukis_contact(i: &Install, who: &str) -> ContactId {
        deltachat::contact::Contact::lookup_id_by_addr(
            i.person("yuki"),
            &crate::hermetic::address(who),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("Yuki's contact")
    }

    /// **Its first outside group is its group, and in a second it reads and
    /// says nothing, and Yuki is told once** (#971 dedicated envoys, design
    /// §2). Trip has Sam in it; so has Hikes, which Yuki adds e1 to after.
    #[tokio::test(flavor = "multi_thread")]
    async fn in_a_second_outside_group_an_envoy_reads_and_says_nothing_and_yuki_is_told_once() {
        let i = yukis_envoy("envoy-group-second").await;
        let trip = i.group("yuki", "Trip", &["e1", "sam"]).await;
        yuki_says(&i, trip, "hello trip").await;
        let trip_id = grpid_of(&i, trip).await;
        assert_eq!(its_group(&i.home, &e1_key()), Some(trip_id.clone()));

        let hikes = i.group("yuki", "Hikes", &["e1", "sam"]).await;
        yuki_says(&i, hikes, "hello hikes").await;
        yuki_says(&i, hikes, "anyone?").await;
        let hikes_id = grpid_of(&i, hikes).await;
        assert_eq!(refused_reads(&i, &hikes_id), 2, "it read Hikes");
        let (_, e1) = i.agent("e1");
        let e = crate::dc::send_text(&e1, on_e1(&i, &hikes_id).await, "hi".into())
            .await
            .expect_err("it spoke in Hikes");
        assert!(crate::floor::is_silent(&e), "{e:#}");
        assert_eq!(
            told_yuki(&i).await,
            ["Unu - e1 only works in Trip, so it's staying silent in Hikes. Remove it there."]
        );
        crate::dc::send_text(&e1, on_e1(&i, &trip_id).await, "still here".into())
            .await
            .expect("it speaks in Trip");
        assert_eq!(its_group(&i.home, &e1_key()), Some(trip_id), "for life");
    }

    /// **Its person's own group that gains someone outside** goes silent the
    /// same way, and carries on once they leave.
    #[tokio::test(flavor = "multi_thread")]
    async fn its_persons_own_group_with_an_outsider_is_silent_until_they_leave() {
        let i = yukis_envoy("envoy-group-office").await;
        claim(&i.home, &e1_key(), "trip-elsewhere").unwrap();
        let office = i.group("yuki", "Office", &["j1", "e1"]).await;
        yuki_says(&i, office, "morning").await;
        let office_id = grpid_of(&i, office).await;
        let (_, e1) = i.agent("e1");
        crate::dc::send_text(&e1, on_e1(&i, &office_id).await, "morning".into())
            .await
            .expect("its person's own group");
        let sam = yukis_contact(&i, "sam").await;
        deltachat::chat::add_contact_to_chat(i.person("yuki"), office, sam)
            .await
            .unwrap();
        yuki_says(&i, office, "meet Sam").await;
        let e = crate::dc::send_text(&e1, on_e1(&i, &office_id).await, "hi Sam".into())
            .await
            .expect_err("Sam is outside");
        assert!(crate::floor::is_silent(&e), "{e:#}");
        assert_eq!(told_yuki(&i).await.len(), 1, "told once");
        deltachat::chat::remove_contact_from_chat(i.person("yuki"), office, sam)
            .await
            .unwrap();
        i.deliver().await;
        crate::dc::send_text(&e1, on_e1(&i, &office_id).await, "back to us".into())
            .await
            .expect("its person's own again");
    }

    /// **A send claims no group** (deploy's review of #1160, I2): every send
    /// passes `floor::may_speak`, a card's update too, so an envoy with no
    /// group yet is refused in an outside group it hasn't read in, and
    /// nothing is claimed; its first read or turn there claims it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_send_claims_no_group() {
        let i = yukis_envoy("envoy-group-send").await;
        let trip = i.group("yuki", "Trip", &["e1", "sam"]).await;
        i.says("yuki", trip, "hello").await;
        // Delivered, not walked: nothing read.
        i.deliver().await;
        let trip_id = grpid_of(&i, trip).await;
        let (_, ec) = i.agent("e1");
        let e = crate::dc::send_text(&ec, on_e1(&i, &trip_id).await, "hello all".into())
            .await
            .expect_err("a send claimed it");
        assert!(crate::floor::is_silent(&e), "{e:#}");
        assert_eq!(its_group(&i.home, &e1_key()), None);
    }

    /// **A group it was taken out of claims nothing and tells nobody**: the
    /// removal line arrives where it is no longer a member.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_it_was_taken_out_of_claims_nothing() {
        let i = yukis_envoy("envoy-group-removed").await;
        claim(&i.home, &e1_key(), "trip-elsewhere").unwrap();
        let hikes = i.group("yuki", "Hikes", &["e1", "sam"]).await;
        i.says("yuki", hikes, "hello").await;
        i.deliver().await;
        let e1c = yukis_contact(&i, "e1").await;
        deltachat::chat::remove_contact_from_chat(i.person("yuki"), hikes, e1c)
            .await
            .unwrap();
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(told_yuki(&i).await.is_empty(), "told about a group it left");
    }

    /// **Offered no turn in a group it isn't for** (design §2,
    /// `rooms::ring_among`'s site): Hikes' ring, read from j1's account, is
    /// j1 alone; Trip's holds e1. Unassigned, it is offered turns.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_is_offered_turns_only_in_its_group() {
        let i = yukis_envoy("envoy-group-ring").await;
        let trip = i.group("yuki", "Trip", &["j1", "e1", "sam"]).await;
        let hikes = i.group("yuki", "Hikes", &["j1", "e1", "sam"]).await;
        i.says("yuki", trip, "hello").await;
        i.says("yuki", hikes, "hello").await;
        i.deliver().await;
        let (j1, j1c) = i.agent("j1");
        let ring = |c: ConvId| {
            let (j1, j1c) = (j1.clone(), j1c.clone());
            let reg = i.st.registry.clone();
            async move {
                let p = crate::rooms::presence(&j1c, &c, &reg, &j1)
                    .await
                    .expect("read");
                p.agents
                    .iter()
                    .map(|a| a.agent.0.clone())
                    .collect::<Vec<_>>()
            }
        };
        let (trip_id, hikes_id) = (grpid_of(&i, trip).await, grpid_of(&i, hikes).await);
        assert_eq!(
            ring(ConvId(hikes_id.clone())).await,
            ["e1", "j1"],
            "unassigned"
        );
        claim(&i.home, &e1_key(), &trip_id).unwrap();
        assert_eq!(ring(ConvId(trip_id)).await, ["e1", "j1"]);
        assert_eq!(
            ring(ConvId(hikes_id)).await,
            ["j1"],
            "offered a turn in Hikes"
        );
    }

    /// **Nothing from a group it isn't for reaches its other turns**: its
    /// turn in Yuki's chat with it lists Trip among its other rooms, and not
    /// Hikes.
    #[tokio::test(flavor = "multi_thread")]
    async fn its_other_turns_never_list_a_group_it_isnt_for() {
        let i = yukis_envoy("envoy-group-others").await;
        let trip = i.group("yuki", "Trip", &["e1", "sam"]).await;
        let hikes = i.group("yuki", "Hikes", &["e1", "sam"]).await;
        i.says("yuki", trip, "hello").await;
        i.says("yuki", hikes, "hello").await;
        i.deliver().await;
        let (trip_id, hikes_id) = (grpid_of(&i, trip).await, grpid_of(&i, hikes).await);
        claim(&i.home, &e1_key(), &trip_id).unwrap();
        let (e1, _) = i.agent("e1");
        let dm = ConvId::direct(
            &crate::hermetic::address("e1"),
            &crate::hermetic::address("yuki"),
        );
        let listed: Vec<String> =
            crate::rooms::others_for(&i.accounts, &i.st.registry, &e1, &dm, None)
                .await
                .into_iter()
                .map(|o| o.conv.0)
                .collect();
        assert!(listed.contains(&trip_id), "{listed:?}");
        assert!(!listed.contains(&hikes_id), "{listed:?}");
    }

    /// **No work from a group it isn't for**: a row for e1 from Hikes isn't
    /// given to it, and one it already has waits; one from Trip is as before.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_takes_no_work_from_a_group_it_isnt_for() {
        let i = yukis_envoy("envoy-group-work").await;
        let trip = i.group("yuki", "Trip", &["e1", "sam"]).await;
        let hikes = i.group("yuki", "Hikes", &["e1", "sam"]).await;
        i.says("yuki", trip, "hello").await;
        i.says("yuki", hikes, "hello").await;
        i.deliver().await;
        let (trip_id, hikes_id) = (grpid_of(&i, trip).await, grpid_of(&i, hikes).await);
        claim(&i.home, &e1_key(), &trip_id).unwrap();
        let row_in = |conv: &str| {
            let tasks = vilago_core::Tasks::open(&i.home).unwrap();
            let id = tasks
                .create(vilago_core::NewRow {
                    conv: ConvId(conv.into()),
                    by: Some(vilago_core::Party::Human {
                        human: vilago_core::HumanId("yuki".into()),
                    }),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new("plan the day").unwrap(),
                    to: vilago_core::Party::Agent { instance: e1_key() },
                    ..Default::default()
                })
                .unwrap()
                .id;
            tasks.row(&id).unwrap().expect("the row")
        };
        let reg = &i.st.registry;
        let away = crate::work::envoy_away(&i.accounts, reg, &row_in(&hikes_id), &e1_key()).await;
        assert!(
            away.as_deref().is_some_and(|w| w.contains("isn't for")),
            "given work from Hikes: {away:?}"
        );
        assert_eq!(
            crate::work::envoy_away(&i.accounts, reg, &row_in(&trip_id), &e1_key()).await,
            None
        );
        assert_eq!(
            crate::work::held_by_silence(&i.accounts, reg, &e1_key(), &ConvId(hikes_id)).await,
            Some(NOT_ITS_GROUP)
        );
        assert_eq!(
            crate::work::held_by_silence(&i.accounts, reg, &e1_key(), &ConvId(trip_id)).await,
            None
        );
    }

    /// **A store that is there and can't be read keeps it out and is kept**
    /// (the final review's I4): no claim, the bytes untouched, and every
    /// group with someone outside is elsewhere.
    #[test]
    fn a_store_that_cant_be_read_keeps_it_out_and_is_kept() {
        let home = vilago_core::test_support::scratch("envoy-group-unreadable");
        let file = home.join("envoy-groups.json");
        std::fs::write(&file, b"{not json").unwrap();
        let r = reg();
        let e1 = inst(&r, "e1");
        assert!(claim(&home, &e1.key(), "trip").is_err(), "claimed");
        assert_eq!(std::fs::read(&file).unwrap(), b"{not json");
        let outside = [me(), m(10, Some(YUKI)), m(12, Some(SAM))];
        let its = its_group(&home, &e1.key());
        assert_eq!(
            place(&r, &e1, &e1, its.as_deref(), "trip", &outside),
            Place::Elsewhere
        );
        assert!(left_out(&home, &r, &e1.key(), Some("trip")));
    }

    /// **A group it was taken out of is never its group** (the final
    /// review's I1): with no group yet, e1 is put in Hikes and taken out
    /// before anything there is walked; the removal, walked, and a send
    /// there claim nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_it_was_taken_out_of_isnt_claimed_by_one_with_no_group() {
        let i = yukis_envoy("envoy-group-removed-none").await;
        let hikes = i.group("yuki", "Hikes", &["e1", "sam"]).await;
        i.says("yuki", hikes, "hello").await;
        i.deliver().await;
        let hikes_id = grpid_of(&i, hikes).await;
        let e1c = yukis_contact(&i, "e1").await;
        deltachat::chat::remove_contact_from_chat(i.person("yuki"), hikes, e1c)
            .await
            .unwrap();
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let (_, ec) = i.agent("e1");
        let _ = crate::floor::may_speak(&ec, on_e1(&i, &hikes_id).await).await;
        assert_eq!(
            its_group(&i.home, &e1_key()),
            None,
            "claimed a group it left"
        );
        assert!(told_yuki(&i).await.is_empty());
    }

    /// **The tick picks no group** (the final review's I2): an envoy with no
    /// group yet, in two groups with Sam that nothing has been read or said
    /// in, still has none after the tick that shows Jobs.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_tick_picks_no_group_for_an_envoy_with_none() {
        let i = yukis_envoy("envoy-group-tick").await;
        let trip = i.group("yuki", "Trip", &["e1", "sam"]).await;
        let hikes = i.group("yuki", "Hikes", &["e1", "sam"]).await;
        i.says("yuki", trip, "hello").await;
        i.says("yuki", hikes, "hello").await;
        i.deliver().await;
        crate::envoy_job::on_tick(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st)).await;
        assert_eq!(its_group(&i.home, &e1_key()), None, "the tick picked it");
    }

    /// **Its person's own group isn't its group when someone outside joins**
    /// (design §2; the final review's M6): with no group yet, e1 is in
    /// Office with Yuki and j1; Sam joins and e1 goes silent there, and Trip,
    /// with Sam from the start, becomes its group.
    #[tokio::test(flavor = "multi_thread")]
    async fn its_persons_own_group_doesnt_become_its_group_when_an_outsider_joins() {
        let i = yukis_envoy("envoy-group-own-first").await;
        let office = i.group("yuki", "Office", &["j1", "e1"]).await;
        yuki_says(&i, office, "morning").await;
        let sam = yukis_contact(&i, "sam").await;
        deltachat::chat::add_contact_to_chat(i.person("yuki"), office, sam)
            .await
            .unwrap();
        yuki_says(&i, office, "meet Sam").await;
        assert_eq!(
            its_group(&i.home, &e1_key()),
            None,
            "Office became its group"
        );
        let office_id = grpid_of(&i, office).await;
        let (_, ec) = i.agent("e1");
        let e = crate::dc::send_text(&ec, on_e1(&i, &office_id).await, "hi Sam".into())
            .await
            .expect_err("Sam is outside");
        assert!(crate::floor::is_silent(&e), "{e:#}");
        let trip = i.group("yuki", "Trip", &["e1", "sam"]).await;
        yuki_says(&i, trip, "hello trip").await;
        assert_eq!(
            its_group(&i.home, &e1_key()),
            Some(grpid_of(&i, trip).await)
        );
    }

    /// **A stranger's group never becomes its group** (deploy's review of
    /// #1160, I1): with no group yet, e1 is in a group with Ann, whom no one
    /// here knows; walking it claims nothing, and Trip, after, is its group.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_strangers_group_never_becomes_its_group() {
        let mut i = yukis_envoy("envoy-group-stranger").await;
        i.add_stranger("ann").await;
        let with_ann = i.group("yuki", "With Ann", &["e1", "ann"]).await;
        yuki_says(&i, with_ann, "hello").await;
        assert_eq!(its_group(&i.home, &e1_key()), None, "a stranger's group");
        let trip = i.group("yuki", "Trip", &["e1", "sam"]).await;
        yuki_says(&i, trip, "hello").await;
        assert_eq!(
            its_group(&i.home, &e1_key()),
            Some(grpid_of(&i, trip).await)
        );
    }

    /// A row for e1 in `conv`, asked by Yuki.
    fn a_row_for_e1(i: &Install, conv: &str) -> vilago_core::TaskId {
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: ConvId(conv.into()),
                by: Some(vilago_core::Party::Human {
                    human: vilago_core::HumanId("yuki".into()),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("plan the day").unwrap(),
                to: vilago_core::Party::Agent { instance: e1_key() },
                ..Default::default()
            })
            .unwrap()
            .id
    }

    /// **Its turn claims its first group, and is refused in another**
    /// (deploy's review of #1160, I4): one check where every turn reads its
    /// room. e1, with no group, is read into Trip, which becomes its group;
    /// read into Hikes, its turn is refused, and Hikes, which has a row for
    /// it, isn't among its own (I3).
    #[tokio::test(flavor = "multi_thread")]
    async fn its_turn_claims_its_first_group_and_is_refused_in_another() {
        let i = yukis_envoy("envoy-group-turn").await;
        let trip = i.group("yuki", "Trip", &["e1", "sam"]).await;
        let hikes = i.group("yuki", "Hikes", &["e1", "sam"]).await;
        i.says("yuki", trip, "hello").await;
        i.says("yuki", hikes, "hello").await;
        i.deliver().await;
        let (trip_id, hikes_id) = (grpid_of(&i, trip).await, grpid_of(&i, hikes).await);
        a_row_for_e1(&i, &hikes_id);
        let (e1, _) = i.agent("e1");
        let room = crate::rooms::InRoom::read(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            &e1,
            &ConvId(trip_id.clone()),
        )
        .await;
        assert_eq!(room.envoy_refused, None);
        assert_eq!(its_group(&i.home, &e1_key()), Some(trip_id.clone()));
        assert!(room.member_of.contains(&ConvId(trip_id)));
        assert!(
            !room.member_of.contains(&ConvId(hikes_id.clone())),
            "Hikes is its own: {:?}",
            room.member_of
        );
        let there = crate::rooms::InRoom::read(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            &e1,
            &ConvId(hikes_id),
        )
        .await;
        assert!(there.envoy_refused.is_some(), "a turn in Hikes");
    }

    /// **Nothing from a group it isn't for is given to it** (deploy's review
    /// of #1160, I3): j1's turn in Hikes knows e1 is kept out there, and
    /// `assign_task` to e1 is refused; in Trip, its group, it is given.
    #[tokio::test(flavor = "multi_thread")]
    async fn nothing_from_a_group_it_isnt_for_is_assigned_to_it() {
        let i = yukis_envoy("envoy-group-assign").await;
        let trip = i.group("yuki", "Trip", &["j1", "e1", "sam"]).await;
        let hikes = i.group("yuki", "Hikes", &["j1", "e1", "sam"]).await;
        i.says("yuki", trip, "hello").await;
        i.says("yuki", hikes, "hello").await;
        i.deliver().await;
        let (trip_id, hikes_id) = (grpid_of(&i, trip).await, grpid_of(&i, hikes).await);
        claim(&i.home, &e1_key(), &trip_id).unwrap();
        let (j1, _) = i.agent("j1");
        for (conv, given) in [(hikes_id, false), (trip_id, true)] {
            let conv = ConvId(conv);
            let room = crate::rooms::InRoom::read(
                vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
                &j1,
                &conv,
            )
            .await;
            let mut ctx = i.tool_ctx("j1", vilago_tools::Requester::Owner, &conv, None);
            ctx.envoys_kept_out = room.envoys_kept_out.clone();
            let out = vilago_tools::Registry::standard().call(
                &ctx,
                "assign_task",
                &serde_json::json!({
                    "to": "e1", "title": "plan the day", "verb": "do", "pointer": "docs/plan.md"
                }),
            );
            assert_eq!(out.is_ok(), given, "{}: {}", conv.0, out.text());
        }
    }

    /// **Nobody is told while the store can't be read** (deploy's review of
    /// #1160, I7): every outside group, its own too, reads as elsewhere then;
    /// and the file is left as it is.
    #[tokio::test(flavor = "multi_thread")]
    async fn nobody_is_told_while_the_store_cant_be_read() {
        let i = yukis_envoy("envoy-group-unreadable-told").await;
        let file = i.home.join("envoy-groups.json");
        std::fs::write(&file, b"{not json").unwrap();
        let trip = i.group("yuki", "Trip", &["e1", "sam"]).await;
        yuki_says(&i, trip, "hello").await;
        assert!(told_yuki(&i).await.is_empty(), "told");
        assert_eq!(std::fs::read(&file).unwrap(), b"{not json");
    }

    /// **A record keeps what a later build wrote** (deploy's review of
    /// #1160, M7): fields this build doesn't know survive its writes.
    #[test]
    fn a_record_keeps_what_a_later_build_wrote() {
        let home = vilago_core::test_support::scratch("envoy-group-rest");
        let file = home.join("envoy-groups.json");
        std::fs::write(
            &file,
            r#"{"envoys":{"yuki/e1":{"later":1}},"chosen_later":{"x":"y"}}"#,
        )
        .unwrap();
        assert!(claim(&home, &InstanceKey::new("yuki", "e1"), "trip").unwrap());
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(v["envoys"]["yuki/e1"]["later"], 1, "{v}");
        assert_eq!(v["envoys"]["yuki/e1"]["grpid"], "trip", "{v}");
        assert_eq!(v["chosen_later"]["x"], "y", "{v}");
    }

    /// **A group's card is never an envoy's that may not speak there**
    /// (deploy's review of #1160, I2): with no group yet, e1, alone of Yuki's
    /// in Hikes, posts no card there and claims nothing; the card it posts in
    /// Yuki's own Office moves to j1 once Sam and j1 join.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_groups_card_is_never_an_envoys_that_may_not_speak_there() {
        let i = yukis_envoy("envoy-group-card").await;
        let hikes = i.group("yuki", "Hikes", &["e1", "sam"]).await;
        i.says("yuki", hikes, "hello").await;
        i.deliver().await;
        let hikes_c = ConvId(grpid_of(&i, hikes).await);
        let posted = crate::board::refresh_board(&i.home, &i.accounts, &i.st, &hikes_c, &[]).await;
        assert!(
            !posted.as_ref().is_ok_and(|p| *p),
            "e1 posted Hikes' card: {posted:?}"
        );
        assert_eq!(its_group(&i.home, &e1_key()), None, "a card claimed Hikes");
        claim(&i.home, &e1_key(), "trip-elsewhere").unwrap();
        let office = i.group("yuki", "Office", &["e1"]).await;
        i.says("yuki", office, "morning").await;
        i.deliver().await;
        let office_c = ConvId(grpid_of(&i, office).await);
        crate::board::refresh_board(&i.home, &i.accounts, &i.st, &office_c, &[])
            .await
            .expect("e1 posts its person's own group's card");
        let on = |c: &ConvId| crate::board::cards(&i.home).load().by_conv[&c.slug()].account;
        let (e1, _) = i.agent("e1");
        let (j1, _) = i.agent("j1");
        assert_eq!(on(&office_c), e1.account);
        for who in ["sam", "j1"] {
            let c = yukis_contact(&i, who).await;
            deltachat::chat::add_contact_to_chat(i.person("yuki"), office, c)
                .await
                .unwrap();
        }
        i.says("yuki", office, "meet Sam").await;
        i.deliver().await;
        crate::board::refresh_board(&i.home, &i.accounts, &i.st, &office_c, &[])
            .await
            .expect("the card moves");
        assert_eq!(on(&office_c), j1.account, "the card stayed on e1");
    }

    /// **Nor does it act on one from there** (deploy's review of #1160,
    /// I3): e1's turn in Trip, its group, can't note on a row for it from
    /// Hikes, and the refusal names no more than its id.
    #[tokio::test(flavor = "multi_thread")]
    async fn it_acts_on_no_row_from_a_group_it_isnt_for() {
        let i = yukis_envoy("envoy-group-act").await;
        let trip = i.group("yuki", "Trip", &["e1", "sam"]).await;
        let hikes = i.group("yuki", "Hikes", &["e1", "sam"]).await;
        i.says("yuki", trip, "hello").await;
        i.says("yuki", hikes, "hello").await;
        i.deliver().await;
        let (trip_id, hikes_id) = (grpid_of(&i, trip).await, grpid_of(&i, hikes).await);
        claim(&i.home, &e1_key(), &trip_id).unwrap();
        let row = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: ConvId(hikes_id),
                by: Some(vilago_core::Party::Human {
                    human: vilago_core::HumanId("yuki".into()),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("plan the hike").unwrap(),
                to: vilago_core::Party::Agent { instance: e1_key() },
                ..Default::default()
            })
            .unwrap()
            .id;
        let (e1, _) = i.agent("e1");
        let trip_c = ConvId(trip_id);
        let room = crate::rooms::InRoom::read(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            &e1,
            &trip_c,
        )
        .await;
        let mut ctx = i.tool_ctx("e1", vilago_tools::Requester::Owner, &trip_c, None);
        ctx.member_of = room.member_of.clone();
        let out = vilago_tools::Registry::standard().call(
            &ctx,
            "task_act",
            &serde_json::json!({"id": row.0, "act": "note", "note": "done in Trip"}),
        );
        assert!(
            !out.is_ok(),
            "acted on Hikes' row from Trip: {}",
            out.text()
        );
        assert!(!out.text().contains("plan the hike"), "{}", out.text());
    }

    /// **A stranger who leaves doesn't make it its group** (deploy's second
    /// pass on #1160): the removal line is no message from someone known, so
    /// it claims nothing; Yuki's next message does.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_strangers_leaving_claims_nothing() {
        let mut i = yukis_envoy("envoy-group-stranger-leaves").await;
        i.add_stranger("ann").await;
        let with_ann = i.group("yuki", "With Ann", &["e1", "sam", "ann"]).await;
        yuki_says(&i, with_ann, "hello").await;
        let ann = yukis_contact(&i, "ann").await;
        deltachat::chat::remove_contact_from_chat(i.person("yuki"), with_ann, ann)
            .await
            .unwrap();
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(
            its_group(&i.home, &e1_key()),
            None,
            "the removal claimed it"
        );
        yuki_says(&i, with_ann, "now just us and Sam").await;
        assert_eq!(
            its_group(&i.home, &e1_key()),
            Some(grpid_of(&i, with_ann).await)
        );
    }

    /// **No work for it in a group it isn't in** (deploy's second pass on
    /// #1160): j1, in Yuki's Office without e1, can't assign e1 a task there.
    #[tokio::test(flavor = "multi_thread")]
    async fn nothing_is_assigned_to_it_in_a_group_it_isnt_in() {
        let i = yukis_envoy("envoy-group-assign-absent").await;
        let office = i.group("yuki", "Office", &["j1"]).await;
        i.says("yuki", office, "morning").await;
        i.deliver().await;
        let office_c = ConvId(grpid_of(&i, office).await);
        let (j1, _) = i.agent("j1");
        let room = crate::rooms::InRoom::read(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            &j1,
            &office_c,
        )
        .await;
        let mut ctx = i.tool_ctx("j1", vilago_tools::Requester::Owner, &office_c, None);
        ctx.envoys_kept_out = room.envoys_kept_out.clone();
        let out = vilago_tools::Registry::standard().call(
            &ctx,
            "assign_task",
            &serde_json::json!({
                "to": "e1", "title": "file the receipts", "verb": "do", "pointer": "docs/r.md"
            }),
        );
        assert!(!out.is_ok(), "{}", out.text());
    }

    /// **An envoy made for a group** (#971 dedicated envoys, design §1): its
    /// person's groups with an agent of theirs are listed, outsiders or not;
    /// the one picked is its group, and it is added there by Yuki's j1. A
    /// second is refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_made_for_a_group_is_its_group_and_joins_it() {
        let i = yukis_envoy("envoy-group-made-for").await;
        let trip = i.group("yuki", "Trip", &["j1", "sam"]).await;
        let office = i.group("yuki", "Office", &["j1"]).await;
        let just_us = i.group("yuki", "Just us", &["sam"]).await;
        for g in [trip, office, just_us] {
            i.says("yuki", g, "hello").await;
        }
        i.deliver().await;
        let (trip_id, office_id) = (grpid_of(&i, trip).await, grpid_of(&i, office).await);
        let yuki = vilago_core::HumanId("yuki".into());
        let account = |a: u32| i.accounts.get(&a).cloned();
        let mut listed: Vec<(String, String, String)> =
            groups_of(&i.home, account, &i.st.registry, &yuki)
                .await
                .into_iter()
                .map(|g| (g.conv.0, g.name, g.adder.agent.0))
                .collect();
        listed.sort();
        let mut want = vec![
            (trip_id.clone(), "Trip".to_string(), "j1".to_string()),
            (office_id.clone(), "Office".to_string(), "j1".to_string()),
        ];
        want.sort();
        assert_eq!(listed, want, "not Just us, which has no agent of Yuki's");
        let (e1, _) = i.agent("e1");
        let g = claim_chosen(&i.home, account, &i.st.registry, &yuki, &e1.key(), &trip_id)
            .await
            .expect("claimed");
        add_to_group(account, &i.st.registry, &g, e1.account)
            .await
            .expect("added");
        assert_eq!(its_group(&i.home, &e1_key()), Some(trip_id.clone()));
        let (_, j1c) = i.agent("j1");
        let chat = crate::rooms::find_by_grpid(&j1c, &trip_id)
            .await
            .unwrap()
            .unwrap();
        let members = crate::rooms::members_of_chat(&j1c, chat).await.unwrap();
        assert!(
            members
                .iter()
                .any(|m| m.addr == crate::hermetic::address("e1")),
            "e1 isn't in Trip"
        );
        assert!(
            claim_chosen(
                &i.home,
                account,
                &i.st.registry,
                &yuki,
                &e1.key(),
                &office_id
            )
            .await
            .is_err(),
            "a second group"
        );
    }

    /// **A group with someone unknown in it isn't listed** (deploy's review
    /// of #1162, I1): it could never be its group, and anyone can name a
    /// group; picked anyway, nothing is claimed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_with_someone_unknown_isnt_listed_or_claimed() {
        let mut i = yukis_envoy("envoy-group-made-stranger").await;
        i.add_stranger("ann").await;
        let with_ann = i.group("yuki", "With Ann", &["j1", "ann"]).await;
        let trip = i.group("yuki", "Trip", &["j1", "sam"]).await;
        for g in [with_ann, trip] {
            i.says("yuki", g, "hello").await;
        }
        i.deliver().await;
        let (ann_id, trip_id) = (grpid_of(&i, with_ann).await, grpid_of(&i, trip).await);
        let yuki = vilago_core::HumanId("yuki".into());
        let account = |a: u32| i.accounts.get(&a).cloned();
        let listed: Vec<String> = groups_of(&i.home, account, &i.st.registry, &yuki)
            .await
            .into_iter()
            .map(|g| g.conv.0)
            .collect();
        assert_eq!(listed, vec![trip_id], "the group with Ann in it");
        let (e1, _) = i.agent("e1");
        assert!(
            claim_chosen(&i.home, account, &i.st.registry, &yuki, &e1.key(), &ann_id)
                .await
                .is_err()
        );
        assert_eq!(its_group(&i.home, &e1_key()), None, "claimed");
    }

    /// **Added by an agent that may speak there, and claimed only then**
    /// (deploy's review of #1162, M2 and T4): in Trip, where j1 and e1 both
    /// are, j1 is the one to add a new envoy; Hikes, where only e1 is and it
    /// isn't e1's group, isn't listed, and picking it claims nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn its_adder_may_speak_there_and_nothing_is_claimed_without_one() {
        let mut i = Install::new(
            "envoy-group-adder",
            &[("yuki", &["j1", "e1", "e2"]), ("sam", &["s1"])],
        )
        .await;
        for x in
            i.st.registry
                .instances
                .iter_mut()
                .filter(|x| x.agent.0.starts_with('e'))
        {
            x.kind = vilago_core::AgentKind::Envoy;
        }
        save_state(&i.home, &i.st).unwrap();
        i.answer_with(|_, _| {
            Arc::new(Says::new("noted")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let trip = i.group("yuki", "Trip", &["e1", "j1", "sam"]).await;
        yuki_says(&i, trip, "hello").await;
        let trip_id = grpid_of(&i, trip).await;
        assert_eq!(its_group(&i.home, &e1_key()), Some(trip_id.clone()));
        let hikes = i.group("yuki", "Hikes", &["e1", "sam"]).await;
        yuki_says(&i, hikes, "hello").await;
        let hikes_id = grpid_of(&i, hikes).await;
        let yuki = vilago_core::HumanId("yuki".into());
        let account = |a: u32| i.accounts.get(&a).cloned();
        let listed: Vec<(String, String)> = groups_of(&i.home, account, &i.st.registry, &yuki)
            .await
            .into_iter()
            .map(|g| (g.conv.0, g.adder.agent.0))
            .collect();
        assert_eq!(listed, vec![(trip_id.clone(), "j1".to_string())]);
        let e2 = InstanceKey::new("yuki", "e2");
        assert!(
            claim_chosen(&i.home, account, &i.st.registry, &yuki, &e2, &hikes_id)
                .await
                .is_err()
        );
        assert_eq!(
            its_group(&i.home, &e2),
            None,
            "claimed with nobody to add it"
        );
        let g = claim_chosen(&i.home, account, &i.st.registry, &yuki, &e2, &trip_id)
            .await
            .expect("claimed");
        assert_eq!(g.adder.agent.0, "j1", "an agent before an envoy");
        assert_eq!(its_group(&i.home, &e2), Some(trip_id));
    }

    /// **Two groups of one name are told apart** in the picker (deploy's
    /// review of #1162): by which of them it is, and who is in it.
    #[test]
    fn two_groups_of_one_name_are_told_apart() {
        let g = |conv: &str, name: &str, people: &[&str]| GroupChoice {
            conv: ConvId(conv.into()),
            name: name.into(),
            people: people.iter().map(|p| p.to_string()).collect(),
            adder: InstanceKey::new("yuki", "j1"),
            chat: ChatId::new(10),
        };
        let names = picker_names(&[
            g("g1", "Trip", &["Yuki", "Sam"]),
            g("g2", "Office", &["Yuki"]),
            g("g3", "Trip", &["Ann", "Yuki"]),
        ]);
        let want = [
            ("g1", "Trip (1), with Yuki, Sam"),
            ("g2", "Office"),
            ("g3", "Trip (2), with Ann, Yuki"),
        ]
        .map(|(c, n)| (c.to_string(), n.to_string()));
        assert_eq!(names, want.to_vec());
    }

    /// **An envoy's name, from its group's** (design §3; Yuki: "e3 - Trip
    /// envoy (Yuki)"): at most 40 characters, the group's part clipped; one
    /// line, with no `@` or `·`; none for a group with no name.
    #[test]
    fn an_envoys_name_is_its_groups() {
        assert_eq!(
            envoy_name("Trip", "Yuki").as_deref(),
            Some("Trip envoy (Yuki)")
        );
        let long = envoy_name("The very long summer trips to the mountains", "Yuki").unwrap();
        assert_eq!(long.chars().count(), 40, "{long}");
        assert!(
            long.starts_with("The very long summer trip") && long.ends_with("… envoy (Yuki)"),
            "{long}"
        );
        assert!(vilago_core::edits::check_name(&long).is_ok());
        assert_eq!(
            envoy_name("Trip @home · 2027\nnext", "Yuki").as_deref(),
            Some("Trip home 2027 next envoy (Yuki)")
        );
    }

    /// **Only plain text of its group's name** (deploy's review of #1163, I3
    /// and M5): any member names the group, and the name is in every one of
    /// Yuki's agents' prompts. Letters and digits in NFC, one mark at most on
    /// each, spaces and - ' . , &; letters that show as blank left out;
    /// "envoy (Yuki)" when nothing is left; and clipped, never between a
    /// letter and its mark.
    #[test]
    fn an_envoys_name_keeps_only_plain_text_of_its_groups() {
        let name = |g: &str| envoy_name(g, "Yuki").unwrap_or_default();
        assert_eq!(
            name("Trip\u{3164}\u{115f}\u{1160}\u{ffa0}"),
            "Trip envoy (Yuki)"
        );
        assert_eq!(name("X\u{300}\u{301}\u{302}oo"), "X\u{300}oo envoy (Yuki)");
        assert_eq!(name("Cafe\u{301}"), "Caf\u{e9} envoy (Yuki)");
        assert_eq!(name("Trip \u{1f3d4} / Hikes!"), "Trip Hikes envoy (Yuki)");
        assert_eq!(name("Bob's B&B, Inc."), "Bob's B&B, Inc. envoy (Yuki)");
        for blank in ["\u{3164}", "\u{1f3d4}", "-.-", "  "] {
            assert_eq!(name(blank), "envoy (Yuki)", "{blank:?}");
        }
        let long = name(&"\u{915}\u{94d}".repeat(30));
        assert!(long.ends_with("\u{94d}\u{2026} envoy (Yuki)"), "{long}");
        assert!(long.chars().count() <= 40, "{long}");
    }

    /// **No " - " from its group's name** (deploy's second pass on #1163): a
    /// name given without its serial is split at " - " to find an agent, so a
    /// group named "j1 - Unu", as names were shown before #1299 and are still
    /// read, would find Yuki's j1. A hyphen in a word stays.
    #[test]
    fn its_name_takes_no_separator_from_its_group() {
        assert_eq!(
            envoy_name("j1 - Unu", "Yuki").as_deref(),
            Some("j1 Unu envoy (Yuki)")
        );
        assert_eq!(
            envoy_name("Trip-Hikes -", "Yuki").as_deref(),
            Some("Trip-Hikes envoy (Yuki)")
        );
    }

    /// **No format characters in its name** (PR 3's review, M7): a bidi
    /// override in the group's name, which shows what follows backwards, is
    /// left out, as a control character is.
    #[test]
    fn its_name_carries_no_format_characters() {
        assert_eq!(
            envoy_name("Trip\u{202e}pirT", "Yuki").as_deref(),
            Some("Trip pirT envoy (Yuki)")
        );
    }

    /// **Its name follows its group, on the tick** (design §3): e1, whose
    /// group is Trip, is "Trip envoy (Yuki) - e1" in the registry, on disk and
    /// on its account; Yuki renames Trip, and it follows. j1 keeps its name.
    #[tokio::test(flavor = "multi_thread")]
    async fn its_name_follows_its_group() {
        let mut i = yukis_envoy("envoy-group-name").await;
        let trip = i.group("yuki", "Trip", &["e1", "sam"]).await;
        yuki_says(&i, trip, "hello").await;
        let trip_id = grpid_of(&i, trip).await;
        assert_eq!(its_group(&i.home, &e1_key()), Some(trip_id.clone()));
        let accounts = i.accounts.clone();
        let e1 = vilago_core::AgentId("e1".into());
        let mut st = std::sync::Arc::new(i.st.clone());
        names_follow(&i.home, &accounts, &mut st).await;
        i.st = (*st).clone();
        assert_eq!(i.st.registry.shown(&e1), "Trip envoy (Yuki) - e1");
        let saved = crate::state::load_state(&i.home).unwrap();
        assert_eq!(saved.registry.shown(&e1), "Trip envoy (Yuki) - e1");
        let (_, ec) = i.agent("e1");
        assert_eq!(
            ec.get_config(crate::dc::Config::Displayname)
                .await
                .unwrap()
                .as_deref(),
            Some("Trip envoy (Yuki) - e1")
        );
        assert_eq!(
            i.st.registry.shown(&vilago_core::AgentId("j1".into())),
            "Unu - j1"
        );
        i.renames_group("yuki", trip, "Trip 2027").await;
        // The new name reaches e1's account by delivery (#1210): follow once
        // e1's copy of Trip carries it, waiting by a deadline, not at once.
        let on_its_account = on_e1(&i, &trip_id).await;
        let ii = &i;
        crate::hermetic::until(
            "e1's copy of Trip named \"Trip 2027\"",
            std::time::Duration::from_millis(200),
            || async move {
                ii.deliver().await;
                let (_, ec) = ii.agent("e1");
                let name = crate::dc::chat(&ec, on_its_account)
                    .await
                    .map_err(|e| e.to_string())?
                    .get_name()
                    .to_string();
                if name == "Trip 2027" {
                    Ok(())
                } else {
                    Err(name)
                }
            },
        )
        .await;
        let mut st = std::sync::Arc::new(i.st.clone());
        names_follow(&i.home, &accounts, &mut st).await;
        i.st = (*st).clone();
        assert_eq!(i.st.registry.shown(&e1), "Trip 2027 envoy (Yuki) - e1");
    }

    /// **A group named with its envoy's serial renames it once** (deploy's
    /// review of #1299, B1): `rename` takes the serial out of "E1 Trip envoy
    /// (Yuki)", and the tick after has nothing to rename, so it neither copies
    /// the state nor writes it -- not on every tick, forever.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_named_with_its_envoys_serial_renames_it_once() {
        let i = yukis_envoy("envoy-group-serial").await;
        let trip = i.group("yuki", "E1 Trip", &["e1", "sam"]).await;
        yuki_says(&i, trip, "hello").await;
        let trip_id = grpid_of(&i, trip).await;
        assert_eq!(its_group(&i.home, &e1_key()), Some(trip_id));
        let accounts = i.accounts.clone();
        let e1 = vilago_core::AgentId("e1".into());
        let mut st = std::sync::Arc::new(i.st.clone());
        names_follow(&i.home, &accounts, &mut st).await;
        assert_eq!(st.registry.shown(&e1), "Trip envoy (Yuki) - e1");
        let renamed = st.clone();
        names_follow(&i.home, &accounts, &mut st).await;
        assert!(
            std::sync::Arc::ptr_eq(&renamed, &st),
            "the second tick renamed it again: {}",
            st.registry.shown(&e1)
        );
    }

    /// **Nor another agent's serial in the group's name** (#1301): "Code
    /// helper j1" would make e1 read as Yuki's j1. It is taken out, once; a
    /// chosen serial counts only as the whole name, so "helper" stays a word
    /// beside an agent called that.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_named_with_another_agents_serial_loses_it_once() {
        let i = yukis_envoy("envoy-group-other-serial").await;
        let code = i.group("yuki", "Code helper j1", &["e1", "sam"]).await;
        yuki_says(&i, code, "hello").await;
        assert_eq!(
            its_group(&i.home, &e1_key()),
            Some(grpid_of(&i, code).await)
        );
        let accounts = i.accounts.clone();
        let e1 = vilago_core::AgentId("e1".into());
        let mut with_helper = i.st.clone();
        let yuki = inst(&with_helper.registry, "j1").human;
        with_helper
            .registry
            .add_instance(&yuki, "helper", 9, "helper@example.org");
        let mut st = Arc::new(with_helper);
        names_follow(&i.home, &accounts, &mut st).await;
        assert_eq!(st.registry.shown(&e1), "Code helper envoy (Yuki) - e1");
        let renamed = st.clone();
        names_follow(&i.home, &accounts, &mut st).await;
        assert!(
            Arc::ptr_eq(&renamed, &st),
            "the second tick renamed it again: {}",
            st.registry.shown(&e1)
        );
    }
}
