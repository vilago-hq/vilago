//! **Visitors** (#971 §2; `docs/designs/2026-10-19-visitors-and-envoys-lld.md`):
//! the founder makes someone in one of their groups a visitor of it, from
//! their own seat card's People, after seeing their name, address and key.
//! Delta Chat brings them into the group; this only identifies them there.

use crate::accounts::AccountMap;
use crate::state::State;
use std::path::Path;
use vilago_core::{HumanId, VisitRequests};
use vilago_home::here::Here;

/// **How often the founder's groups are read for the People tab** (deploy's
/// review of #1196, minor 2): the tick comes every 30 s.
const PEOPLE_AGAIN: std::time::Duration = std::time::Duration::from_secs(120);

/// What [`note_people`] last read, by home: when, the founder's
/// Unidentified, and which of the village's people are in each of his groups.
struct PeopleRead {
    at: std::time::Instant,
    unidentified: Vec<serde_json::Value>,
    in_group: std::collections::BTreeMap<String, std::collections::BTreeSet<HumanId>>,
}
type People = std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, PeopleRead>>;

/// **This module's state, the install's** (#1669, step 4 of #1661): what were statics keyed
/// by home, each read through its install now, its key as before.
#[derive(Default)]
#[allow(clippy::type_complexity)]
struct VisitingState {
    /// [`people`].
    people: People,
    /// [`looked_at_now`]'s, by home and group.
    looks: std::sync::Mutex<
        std::collections::BTreeMap<(std::path::PathBuf, String), std::time::Instant>,
    >,
    /// [`quiet`].
    quiet: std::sync::Mutex<Quiet>,
    /// [`people_reads_at`].
    #[cfg(test)]
    people_reads: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, usize>>,
    /// [`look_again_at`].
    #[cfg(test)]
    look_again_for:
        std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, std::time::Duration>>,
    /// [`reads_at`].
    #[cfg(test)]
    reads: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, usize>>,
    /// [`fail_answers_at`].
    #[cfg(test)]
    fail_answers: std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>>,
    /// [`fail_welcomes`].
    #[cfg(test)]
    fail_welcomes: std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>>,
    /// [`requests_read`].
    #[cfg(test)]
    request_reads: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, usize>>,
    /// [`latest_adds`]'s, by the account's database file and chat.
    adds: std::sync::Mutex<
        std::collections::BTreeMap<
            (std::path::PathBuf, u32),
            (u32, std::collections::BTreeMap<String, i64>),
        >,
    >,
}

/// `home`'s [`VisitingState`].
fn state(home: &std::path::Path) -> &'static VisitingState {
    vilago_core::install::Install::of(home).get::<VisitingState>()
}
fn people(home: &Path) -> &'static People {
    &state(home).people
}

/// **Who is unidentified in the founder's groups** (#971 §2.3; PR 2b): a
/// line for each person the install doesn't know, in each group the founder
/// is in himself with one of his agents in it. Read from that agent's copy,
/// his agents before his envoys, as Make visitor reads them, and kept for
/// his seat facts ([`unidentified_facts`]). Each line carries what Make
/// visitor sends (`group`, `key`), the name the record would get, and the
/// groups they visit already. Sorted, so a chat's new message doesn't
/// reorder it. On the housekeeping tick.
pub(crate) async fn note_people(at: Here<'_>, force: bool) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    // **At most every so often** (deploy's review of #1196, minor 2): the
    // tick asks every 30 s; a visitor made asks at once (`force`).
    if !force
        && people(home)
            .lock()
            .ok()
            .is_some_and(|p| p.get(home).is_some_and(|r| r.at.elapsed() < PEOPLE_AGAIN))
    {
        return;
    }
    #[cfg(test)]
    {
        *people_reads_at(home)
            .lock()
            .unwrap()
            .entry(home.to_path_buf())
            .or_default() += 1;
    }
    let registry = &st.registry;
    let Some(founder) = registry.operator().cloned() else {
        return;
    };
    let mut theirs = registry.instances_of(&founder);
    theirs.sort_by_key(|i| registry.is_envoy(&i.key()));
    let mut read = std::collections::BTreeSet::new();
    let mut in_group = std::collections::BTreeMap::new();
    let mut out = Vec::new();
    for inst in theirs {
        let Some(ctx) = accounts.get(&inst.account) else {
            continue;
        };
        for l in crate::rooms::all_conversations(ctx, registry).await {
            if l.direct || read.contains(&l.conv.0) {
                continue;
            }
            let Some(members) = crate::rooms::members_of_chat(ctx, l.chat).await else {
                continue;
            };
            let founders = members.iter().any(|m| {
                registry
                    .human_by_key(m.key.as_deref())
                    .is_some_and(|h| h.id == founder)
            });
            if !founders || !members.iter().any(|m| m.id == crate::dc::ContactId::SELF) {
                continue;
            }
            read.insert(l.conv.0.clone());
            in_group.insert(l.conv.0.clone(), people_in(&members, registry));
            let group_name =
                vilago_core::text::one_line(&l.name, vilago_core::invites::MAX_NAME_CHARS);
            for m in crate::floor::unidentified(&members, registry, Some(&l.conv.0)) {
                let Some(key) = m.key.clone() else {
                    continue;
                };
                let profile = match crate::dc::Contact::get_by_id(ctx, m.id).await {
                    Ok(c) => c.get_authname().to_string(),
                    Err(_) => String::new(),
                };
                let visitor_in: Vec<&str> = registry
                    .visitors
                    .iter()
                    .filter(|v| same_key(Some(&v.key), &key))
                    .map(|v| v.group_name.as_str())
                    .collect();
                out.push(serde_json::json!({
                    "group": l.conv.0,
                    "group_name": group_name,
                    "name": crate::inviting::joining_name(&profile, "Visitor"),
                    "address": m.addr,
                    "key": key,
                    "visitor_in": visitor_in,
                }));
            }
        }
    }
    let at = |v: &serde_json::Value, k: &str| v[k].as_str().unwrap_or("").to_string();
    out.sort_by_key(|v| (at(v, "group_name"), at(v, "name"), at(v, "key")));
    if let Ok(mut p) = people(home).lock() {
        p.insert(
            home.to_path_buf(),
            PeopleRead {
                at: std::time::Instant::now(),
                unidentified: out,
                in_group,
            },
        );
    }
}

/// How many times each install's founder's groups were read for the People
/// tab (deploy's review of #1196, minor 2).
#[cfg(test)]
fn people_reads_at(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, usize>> {
    &state(home).people_reads
}

#[cfg(test)]
fn people_reads(home: &Path) -> usize {
    people_reads_at(home)
        .lock()
        .unwrap()
        .get(home)
        .copied()
        .unwrap_or(0)
}

/// **Which of the village's people are among `members`**, by key (deploy's
/// review of #1196, R1): an agent or an envoy isn't its person, and an
/// address alone is anyone's to claim.
fn people_in(
    members: &[crate::rooms::Member],
    registry: &vilago_core::Humans,
) -> std::collections::BTreeSet<HumanId> {
    members
        .iter()
        .filter_map(|m| {
            registry
                .human_by_key(m.key.as_deref())
                .map(|h| h.id.clone())
        })
        .collect()
}

/// The founder's Unidentified, as [`note_people`] last read it.
pub(crate) fn unidentified_facts(home: &Path) -> Vec<serde_json::Value> {
    people(home)
        .lock()
        .ok()
        .and_then(|p| {
            p.get(home).map(|r| {
                r.unidentified
                    .iter()
                    .take(UNIDENTIFIED_MAX)
                    .cloned()
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// **At most this many Unidentified lines** (deploy's review of #1235): each
/// carries a key and an address, and every push of the founder's seat facts
/// carries them all. The first, in [`note_people`]'s order.
const UNIDENTIFIED_MAX: usize = 50;

/// **Visitors, each once** (#971 §2.6; PR 2b): the name they were made a
/// visitor with, the names of the groups they visit, and since when, the
/// first of those visits. By name.
///
/// **Only the groups `viewer` is in** (deploy's review of #1196, R1): a
/// resident outside a group doesn't learn that it exists, its name or who
/// visits it, by [`note_people`]'s last reading; a group it hasn't read
/// shows to nobody but the founder. He is in every group a visit lasts in
/// (§2.4), so he sees them all.
pub(crate) fn visitors_facts(st: &State, home: &Path, viewer: &HumanId) -> Vec<serde_json::Value> {
    let founder = st.registry.is_operator(viewer);
    let in_group = people(home)
        .lock()
        .ok()
        .and_then(|p| p.get(home).map(|r| r.in_group.clone()))
        .unwrap_or_default();
    let sees = |group: &str| founder || in_group.get(group).is_some_and(|m| m.contains(viewer));
    let mut by_key: std::collections::BTreeMap<String, (String, Vec<String>, u64)> =
        Default::default();
    for v in st.registry.visitors.iter().filter(|v| sees(&v.group)) {
        let k: String = v
            .key
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_uppercase();
        let e = by_key
            .entry(k)
            .or_insert_with(|| (v.name.clone(), Vec::new(), v.made_at));
        e.1.push(v.group_name.clone());
        e.2 = e.2.min(v.made_at);
    }
    let mut out: Vec<(String, serde_json::Value)> = by_key
        .into_values()
        .map(|(name, groups, since)| {
            (
                name.clone(),
                serde_json::json!({"name": name, "groups": groups, "since": since}),
            )
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.into_iter().map(|(_, v)| v).collect()
}

/// **How soon a group's change is read again** (deploy's review of #1178,
/// finding 1): `ChatModified` comes with every send (#360), and the
/// housekeeping tick reads every group with visitors whatever is skipped
/// here.
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_secs(5);

/// **A visit looked at as its group changes** (deploy's reviews of #1173,
/// 3, and #1178, finding 1): a member who left, was removed or was added
/// again, a self-leave included, is a `ChatModified` on each copy of the
/// group. Only a group with visitors is read, only it, and not again within
/// [`LOOK_AGAIN`]. The event only says which group: it is read as the tick
/// reads it ([`Copies`]), so a lagging copy's own change doesn't decide
/// (deploy's review of #1181, 2). While there are no visitors, nothing is
/// read.
pub(crate) async fn on_event(
    home: &Path,
    accounts: &AccountMap,
    st: &mut std::sync::Arc<State>,
    account: u32,
    typ: &crate::dc::EventType,
) {
    let crate::dc::EventType::ChatModified(chat) = typ else {
        return;
    };
    if st.registry.visitors.is_empty() {
        return;
    }
    let Some(ctx) = accounts.get(&account) else {
        return;
    };
    let Ok(group) = crate::dc::chat(ctx, *chat).await.map(|c| c.grpid) else {
        return;
    };
    if group.is_empty() || !st.registry.visitors.iter().any(|v| v.group == group) {
        return;
    }
    if !looked_at_now(home, &group) {
        return;
    }
    #[cfg(test)]
    {
        *reads_at(home)
            .lock()
            .unwrap()
            .entry(home.to_path_buf())
            .or_default() += 1;
    }
    let reading = Copies::new(accounts, &st.registry).read(&group).await;
    let ended = ended_in(home, &st.registry, &group, reading).await;
    let gone: Vec<(String, String)> = ended.into_iter().map(|k| (k, group.clone())).collect();
    if end_visits(home, st, &gone) {
        visits_ended(Here::new(home, accounts, st), &gone).await;
    }
}

/// **Whether `group` may be read now**: not within [`LOOK_AGAIN`] of the last
/// time, by install.
fn looked_at_now(home: &Path, group: &str) -> bool {
    let Ok(mut looks) = state(home).looks.lock() else {
        return true;
    };
    let now = std::time::Instant::now();
    let slot = (home.to_path_buf(), group.to_string());
    if looks
        .get(&slot)
        .is_some_and(|at| now.duration_since(*at) < look_again(home))
    {
        return false;
    }
    looks.insert(slot, now);
    true
}

/// [`LOOK_AGAIN`], or a test's own for `home`.
fn look_again(home: &Path) -> std::time::Duration {
    #[cfg(test)]
    if let Some(d) = look_again_at(home).lock().unwrap().get(home) {
        return *d;
    }
    let _ = home;
    LOOK_AGAIN
}

/// A test's own [`LOOK_AGAIN`], by install (deploy's review of #1181, 1).
#[cfg(test)]
fn look_again_at(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, std::time::Duration>>
{
    &state(home).look_again_for
}

#[cfg(test)]
fn look_again_for_test(home: &Path, d: std::time::Duration) {
    look_again_at(home)
        .lock()
        .unwrap()
        .insert(home.to_path_buf(), d);
}

/// How many times each account's chats were listed to read a group, by
/// its database file (deploy's review of #1181, 4).
///
/// **Not on the install** (#1700): it's counted in `Copies::read`, where only
/// the account is in reach, by its database file, as `floor`'s
/// `said_once::SAID` is kept (#1685).
#[cfg(test)]
static LISTED: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, usize>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(test)]
fn listed(ctx: &crate::dc::Context) -> usize {
    LISTED
        .lock()
        .unwrap()
        .get(ctx.get_dbfile())
        .copied()
        .unwrap_or(0)
}

/// How many groups `on_event` has read, by install.
#[cfg(test)]
fn reads_at(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, usize>> {
    &state(home).reads
}

/// The installs whose answers to requests a test makes fail to be written
/// (deploy's review of #1185, 1).
#[cfg(test)]
fn fail_answers_at(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>> {
    &state(home).fail_answers
}

#[cfg(test)]
fn fail_answers_for_test(home: &Path) {
    fail_answers_at(home)
        .lock()
        .unwrap()
        .insert(home.to_path_buf());
}

/// The installs whose welcomes a test makes fail to send, with an error
/// that names a path (deploy's review of #1186, 1).
#[cfg(test)]
fn fail_welcomes(
    home: &std::path::Path,
) -> &'static std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>> {
    &state(home).fail_welcomes
}

#[cfg(test)]
fn fail_welcomes_for_test(home: &Path) {
    fail_welcomes(home)
        .lock()
        .unwrap()
        .insert(home.to_path_buf());
}

#[cfg(test)]
fn request_reads(home: &Path) -> usize {
    requests_read(home)
        .lock()
        .unwrap()
        .get(home)
        .copied()
        .unwrap_or(0)
}

#[cfg(test)]
fn reads(home: &Path) -> usize {
    reads_at(home)
        .lock()
        .unwrap()
        .get(home)
        .copied()
        .unwrap_or(0)
}

/// The answer to one Make visitor (`visitor.result`).
pub(crate) fn result_json(request: &str, ok: bool, said: &str) -> serde_json::Value {
    serde_json::json!({"v": 1, "kind": "visitor.result", "request": request, "ok": ok, "said": said})
}

/// **Why a Make visitor tap is refused before anything is recorded**, or
/// `None`: only the founder makes someone a visitor (Decided 2).
pub(crate) fn refusal(st: &State, person: &HumanId) -> Option<String> {
    if !st.registry.is_operator(person) {
        let founder = st
            .registry
            .operator()
            .and_then(|o| st.registry.humans.iter().find(|h| &h.id == o))
            .map(|h| h.display.clone())
            .unwrap_or_else(|| "the founder".into());
        return Some(format!("Only {founder} can make someone a visitor."));
    }
    None
}

/// **Make visitor taps, from a seat card** (#971 §2.3): read by
/// `village::on_seat_updates` beside Invite someone. A tap is recorded for
/// the loop, which checks it again with the group in front of it; refused
/// here only for the founder check and a tap the card can't have sent.
pub(crate) async fn seat_updates(
    at: Here<'_>,
    account: u32,
    msg: u32,
    seat: &vilago_core::InstanceKey,
    items: &[serde_json::Value],
) -> anyhow::Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let taps: Vec<&serde_json::Value> = items
        .iter()
        .map(|it| &it["payload"])
        .filter(|p| vilago_board::kinds::takes(vilago_board::kinds::Handler::Visitors, p))
        .collect();
    if taps.is_empty() {
        return Ok(());
    }
    let Some(ctx) = accounts.get(&account).cloned() else {
        return Ok(());
    };
    let card = crate::dc::MsgId::new(msg);
    if !crate::keycard::still_their_one_to_one(&ctx, st, card, &seat.human).await? {
        eprintln!(
            "vilago: {}'s Board card is not in their one-to-one; its visitor.make is not answered",
            seat.human.0
        );
        return Ok(());
    }
    let store = VisitRequests::open(home)?;
    let mut asked = false;
    for p in taps {
        let request = p["request"].as_str().unwrap_or("");
        let group = p["group"].as_str().unwrap_or("");
        let key = p["key"].as_str().unwrap_or("");
        let fits = |s: &str, max: usize| !s.is_empty() && s.len() <= max;
        if p["v"] != 1
            || request.len() != 16
            || !request.bytes().all(|b| b.is_ascii_hexdigit())
            || !fits(group, 256)
            || !fits(key, 128)
            || !key.bytes().all(|b| b.is_ascii_hexdigit())
        {
            eprintln!(
                "vilago: {}'s Board card sent a visitor.make it cannot have; not answered",
                seat.human.0
            );
            continue;
        }
        let refused = refusal(st, &seat.human);
        if let Some(why) = refused {
            crate::cards::post(home, &ctx, card, result_json(request, false, &why), None).await?;
            continue;
        }
        // **The same tap twice asks once**: a request id already recorded
        // is refused by the store, and nothing more is said. **Any other
        // failure is told** (the fresh review's M6).
        match store.ask(&seat.human, group, key, account, msg, request) {
            Ok(_) => asked = true,
            Err(e) if vilago_core::visits::is_taken(&e) => {}
            Err(e) => {
                eprintln!("vilago: a Make visitor wasn't recorded: {e:#}");
                let why = format!("That couldn't be recorded: {e:#}");
                crate::cards::post(home, &ctx, card, result_json(request, false, &why), None)
                    .await?;
            }
        }
    }
    if asked {
        crate::approvals::nudge();
    }
    Ok(())
}

/// What the founder is told when the requests waiting were set aside
/// ([`visitor_pending`]).
pub(crate) const REQUESTS_SET_ASIDE: &str = "The Make visitor requests waiting here couldn't be \
     read, so they were set aside and none of them was done. Tap Make visitor again on the \
     People tab for anyone still waiting.";

/// **Kept while the founder is owed [`REQUESTS_SET_ASIDE`]** (#1234's
/// review): beside the requests, removed once he is told.
const SET_ASIDE_UNTOLD: &str = "visitrequests.untold";

/// [`REQUESTS_SET_ASIDE`], to the founder in a one-to-one with an agent of his;
/// `true` once said.
async fn tell_requests_set_aside(accounts: &AccountMap, st: &State) -> bool {
    let registry = &st.registry;
    let Some(speaker) = registry.operator().and_then(|f| registry.first_agent_of(f)) else {
        return false;
    };
    let Some(ctx) = accounts.get(&speaker.account) else {
        return false;
    };
    match crate::questions::post_question(ctx, registry, &speaker.key(), REQUESTS_SET_ASIDE).await {
        Ok(_) => true,
        Err(e) => {
            eprintln!(
                "vilago: the founder wasn't told his Make visitor requests were set aside: {e:#}"
            );
            false
        }
    }
}

/// **The loop makes the visitors asked for** (#971 §2.3), each checked again
/// on a founder agent's copy of the group, and tells the card. The state is
/// copied only when there is a request.
pub(crate) async fn visitor_pending(
    home: &Path,
    accounts: &AccountMap,
    st: &mut std::sync::Arc<State>,
) -> anyhow::Result<()> {
    let store = VisitRequests::open(home)?;
    // **Told when it couldn't be at the time** (#1234's review).
    let owed = home.join(SET_ASIDE_UNTOLD);
    if owed.exists() && tell_requests_set_aside(accounts, st).await {
        let _ = std::fs::remove_file(&owed);
    }
    // **Read only when something changed** (deploy's review of #1173): the
    // loop passes often, and the last pass found nothing waiting in the file
    // as it is now.
    let stamp = std::fs::metadata(store.path())
        .ok()
        .map(|m| (m.len(), m.modified().ok()));
    if quiet(home)
        .lock()
        .is_ok_and(|q| q.get(home) == Some(&stamp))
    {
        return Ok(());
    }
    #[cfg(test)]
    {
        *requests_read(home)
            .lock()
            .unwrap()
            .entry(home.to_path_buf())
            .or_default() += 1;
    }
    let pending = match store.pending() {
        Ok(p) => p,
        // **A file nothing can be read from is set aside** (#971 F-f; Yuki,
        // 2026-10-24): every reader counts it as a visitor in every group
        // (`vilago_tools::visitor_here_in`), so left there it would hold every
        // group's replies until someone moved it. Its requests are lost, and
        // the founder is told to tap again. One that can't be opened, or that
        // reads once its lock is held, stays, and this tick fails as before.
        Err(e) => {
            let Some(to) = store.set_aside_unreadable()? else {
                return Err(e);
            };
            eprintln!(
                "vilago: {} could not be read ({e:#}), so it was moved to {}",
                store.path().display(),
                to.display()
            );
            std::fs::write(&owed, b"")?;
            if tell_requests_set_aside(accounts, st).await {
                let _ = std::fs::remove_file(&owed);
            }
            return Ok(());
        }
    };
    if pending.is_empty() {
        if let Ok(mut q) = quiet(home).lock() {
            q.insert(home.to_path_buf(), stamp);
        }
        return Ok(());
    }
    let mut made_one = false;
    for r in pending {
        #[cfg(test)]
        if fail_answers_at(home).lock().unwrap().contains(home) {
            anyhow::bail!("a test failed this answer's write");
        }
        // **Made already** (#1173's M7): its visitor recorded, its done line
        // not -- that write failed. Said as made, not refused as already a
        // visitor.
        let earlier = st
            .registry
            .visitor_of(Some(&r.key), &r.group)
            .filter(|v| v.made_by == r.founder && v.made_at >= r.at)
            .map(|v| format!("{} is now a visitor in {}.", v.name, v.group_name));
        let made = if let Some(said) = earlier {
            Ok(said)
        } else {
            make_visitor(home, accounts, std::sync::Arc::make_mut(st), &r).await
        };
        let (ok, said) = match made {
            Ok(said) => {
                store.done(r.seq, &said)?;
                made_one = true;
                (true, said)
            }
            Err(why) => {
                store.refused(r.seq, &why)?;
                (false, why)
            }
        };
        if let Some(ctx) = accounts.get(&r.account) {
            let card = crate::dc::MsgId::new(r.msg);
            if let Err(e) =
                crate::cards::post(home, ctx, card, result_json(&r.request, ok, &said), None).await
            {
                eprintln!("vilago: a Make visitor's answer wasn't posted: {e:#}");
            }
        }
    }
    // **The People tab at once** (PR 2b): a visitor made leaves Unidentified
    // and joins Visitors on the seat cards now, not a tick later.
    if made_one {
        note_people(Here::new(home, accounts, st), true).await;
        if let Err(e) =
            crate::agentcard::refresh_agent_cards(vilago_home::here::Here::new(home, accounts, st))
                .await
        {
            eprintln!("vilago: the People tab doesn't show the visitor made yet: {e:#}");
        }
    }
    // **Kept small** (deploy's reviews of #1173 and #1184): the 20 newest
    // ended kept whole, the rest by their ids, rewritten once 40 have.
    if let Err(e) = store.compact(20, 20) {
        eprintln!("vilago: visitrequests.jsonl wasn't compacted: {e:#}");
    }
    Ok(())
}

/// The file each install's loop last found nothing waiting in, by its
/// length and time.
type Quiet =
    std::collections::BTreeMap<std::path::PathBuf, Option<(u64, Option<std::time::SystemTime>)>>;
fn quiet(home: &std::path::Path) -> &'static std::sync::Mutex<Quiet> {
    &state(home).quiet
}

/// How many times the loop read `visitrequests.jsonl`, by install.
#[cfg(test)]
fn requests_read(
    home: &std::path::Path,
) -> &'static std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, usize>> {
    &state(home).request_reads
}

/// **A visit ends when they leave the group, or are removed** (#971 §2.4),
/// read on the housekeeping tick: a self-leave raises no message (the first
/// visitor build's review, C1). Each group with visitors is read once, from
/// any of the install's agents still in it, and of its visitors these end:
/// - one no longer a member;
/// - one added to it again since they were made a visitor (the fresh
///   review's I-2): a new arrival is the founder's to decide on again;
/// - every one, when none of the install's agents is in it any more (I-1):
///   nobody here can see who is there, and a visitor could have removed them.
///
/// A group whose members can't be read keeps its visitors. Their visits to
/// other groups go on. The state is copied only when one ends, as
/// `names_follow` does.
pub(crate) async fn visits_follow(
    home: &Path,
    accounts: &AccountMap,
    st: &mut std::sync::Arc<State>,
) {
    if st.registry.visitors.is_empty() {
        return;
    }
    // Each account's chats listed once a tick at most (the fresh review's
    // M9).
    let mut copies = Copies::new(accounts, &st.registry);
    let groups: std::collections::BTreeSet<String> = st
        .registry
        .visitors
        .iter()
        .map(|v| v.group.clone())
        .collect();
    let mut gone: Vec<(String, String)> = Vec::new();
    for group in groups {
        let reading = copies.read(&group).await;
        let ended = ended_in(home, &st.registry, &group, reading).await;
        gone.extend(ended.into_iter().map(|k| (k, group.clone())));
    }
    if end_visits(home, st, &gone) {
        visits_ended(Here::new(home, accounts, st), &gone).await;
    }
}

/// **The install's copies of its groups, read in one order** (deploy's
/// reviews of #1178, finding 3, #1181, 2, and #1184, 1): the founder's own
/// accounts first, his agents before his envoys -- the order Make visitor
/// reads them in (`founder_copy`), so the copy a visit was made on comes
/// first and one lagging elsewhere doesn't decide -- then other people's,
/// agents before envoys. An account's chats are listed
/// when a group is first looked for there, and once: the tick lists each
/// once for every group, and a group's change stops at the first copy that
/// reads.
struct Copies<'a> {
    registry: &'a vilago_core::Humans,
    accounts: Vec<&'a crate::dc::Context>,
    listed: Vec<Option<Vec<crate::rooms::Listed>>>,
}

impl<'a> Copies<'a> {
    fn new(accounts: &'a AccountMap, registry: &'a vilago_core::Humans) -> Self {
        // **The founder is the operator**: only he makes visitors
        // (`refusal`), so every visit's `made_by` is him (#1184's review, 2).
        // A second maker would need each visit read from its own maker's
        // copies first.
        let founder = registry.operator();
        let mut ours: Vec<&vilago_core::Instance> = registry.instances.iter().collect();
        ours.sort_by_key(|i| (founder != Some(&i.human), registry.is_envoy(&i.key())));
        let accounts: Vec<&crate::dc::Context> = ours
            .iter()
            .filter_map(|i| accounts.get(&i.account))
            .collect();
        Self {
            registry,
            listed: accounts.iter().map(|_| None).collect(),
            accounts,
        }
    }

    /// [`Reading`] of `group`, from the first copy in this order still in it
    /// whose members read.
    async fn read(&mut self, group: &str) -> Reading {
        let mut unreadable = false;
        for n in 0..self.accounts.len() {
            let ctx = self.accounts[n];
            if self.listed[n].is_none() {
                #[cfg(test)]
                {
                    *LISTED
                        .lock()
                        .unwrap()
                        .entry(ctx.get_dbfile().to_path_buf())
                        .or_default() += 1;
                }
                self.listed[n] = Some(crate::rooms::all_conversations(ctx, self.registry).await);
            }
            let Some(chat) = self.listed[n]
                .iter()
                .flatten()
                .find(|l| !l.direct && l.conv.0 == group)
                .map(|l| l.chat)
            else {
                continue;
            };
            match crate::rooms::members_of_chat(ctx, chat).await {
                None => unreadable = true,
                Some(members) if members.iter().any(|m| m.id == crate::dc::ContactId::SELF) => {
                    return Reading::Members {
                        ctx: ctx.clone(),
                        chat,
                        members,
                    };
                }
                // A copy it has left reads nobody.
                Some(_) => {}
            }
        }
        if unreadable {
            Reading::Unreadable
        } else {
            Reading::NoneOfOurs
        }
    }
}

/// **The keys whose visit to `group` has ended**, as `reading` shows it
/// ([`visits_follow`]).
async fn ended_in(
    home: &std::path::Path,
    registry: &vilago_core::Humans,
    group: &str,
    reading: Reading,
) -> Vec<String> {
    let of_group = registry.visitors.iter().filter(|v| v.group == group);
    match reading {
        Reading::Unreadable => Vec::new(),
        Reading::NoneOfOurs => of_group.map(|v| v.key.clone()).collect(),
        Reading::Members { ctx, chat, members } => {
            let adds = latest_adds(home, &ctx, chat).await;
            of_group
                .filter(|v| {
                    // **The founder must be in it for as long as it
                    // lasts** (Yuki, 2026-10-22: "Yes, it ends").
                    let founder_there = members.iter().any(|m| {
                        registry
                            .human_by_key(m.key.as_deref())
                            .is_some_and(|h| h.id == v.made_by)
                    });
                    let there = members.iter().any(|m| same_key(m.key.as_deref(), &v.key));
                    // **One received in the visit's own second counts**
                    // (deploy's review of #1178): at a second's grain it
                    // can't be told from one before, and ending fails
                    // closed.
                    let again = adds
                        .iter()
                        .any(|(k, at)| same_key(Some(k), &v.key) && *at >= v.made_at as i64);
                    !founder_there || !there || again
                })
                .map(|v| v.key.clone())
                .collect()
        }
    }
}

/// **These visits ended**, `(key, group)`, saved: the state is copied only
/// when one ends, as `names_follow` does. `true` when they were, for
/// [`visits_ended`] to follow.
fn end_visits(home: &Path, st: &mut std::sync::Arc<State>, gone: &[(String, String)]) -> bool {
    if gone.is_empty() {
        return false;
    }
    let mut next = (**st).clone();
    for (key, group) in gone {
        next.registry.drop_visitor(key, group);
    }
    if let Err(e) = crate::state::save_state(home, &next) {
        eprintln!("vilago: visits that ended weren't saved, so they end on the next tick: {e:#}");
        return false;
    }
    *st = std::sync::Arc::new(next);
    true
}

/// **What follows visits that ended**, `(key, group)`, once their records
/// are dropped and saved, however they ended (#971; deploy, 2026-10-24): on
/// the tick ([`visits_follow`]), on the group's event ([`on_event`]), and
/// when they join as a resident (`inviting::on_handshake`).
pub(crate) async fn visits_ended(at: Here<'_>, gone: &[(String, String)]) {
    let (home, st) = (at.home(), at.state());
    for (key, group) in gone {
        // **Told of again, if they come back** (#1173's M2).
        crate::floor::forget_told(home, group, key);
        // **Its turns' folders, once nobody visits** (#971 R3, F5).
        if !st.registry.visitors.iter().any(|v| &v.group == group) {
            crate::turn_spawned::remove_visiting(home, &st.registry, Some(group));
        }
        println!("vilago: a visit to {group} ended");
    }
    // **Their cards show them the board again** (#971 7b).
    let groups: std::collections::BTreeSet<&String> = gone.iter().map(|(_, g)| g).collect();
    for g in groups {
        let conv = vilago_core::ConvId(g.clone());
        if let Err(e) = crate::board::refresh_carded(at, &conv).await {
            eprintln!("vilago: {g}'s card wasn't refreshed after its visit: {e:#}");
        }
    }
}

/// One group, as the install's agents can read it.
enum Reading {
    /// An agent still in it, and who is there.
    Members {
        ctx: crate::dc::Context,
        chat: crate::dc::ChatId,
        members: Vec<crate::rooms::Member>,
    },
    /// None of the install's agents is in it.
    NoneOfOurs,
    /// Some are, but who is there can't be read.
    Unreadable,
}

/// One key, however it is cased or spaced.
fn same_key(a: Option<&str>, b: &str) -> bool {
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_uppercase()
    };
    a.is_some_and(|a| !b.trim().is_empty() && norm(a) == norm(b))
}

/// **When each key was last added to `chat`**, by when `ctx` received its
/// member-added line (the fresh review's I-2; deploy's review of #1178,
/// finding 2): each line read once and kept in memory, by the account's
/// database file.
async fn latest_adds(
    home: &std::path::Path,
    ctx: &crate::dc::Context,
    chat: crate::dc::ChatId,
) -> std::collections::BTreeMap<String, i64> {
    let index = &state(home).adds;
    let slot = (ctx.get_dbfile().to_path_buf(), chat.to_u32());
    let (mut read_to, mut adds) = index
        .lock()
        .ok()
        .and_then(|i| i.get(&slot).cloned())
        .unwrap_or_default();
    let Ok(items) = crate::dc::chat_items(ctx, chat).await else {
        return adds;
    };
    for item in items {
        let crate::dc::ChatItem::Message { msg_id } = item else {
            continue;
        };
        if msg_id.to_u32() <= read_to {
            continue;
        }
        read_to = msg_id.to_u32();
        let Ok(m) = crate::dc::Message::load_from_db(ctx, msg_id).await else {
            continue;
        };
        if m.get_info_type() != crate::dc::SystemMessage::MemberAddedToGroup {
            continue;
        }
        let Ok(Some(c)) = m.get_info_contact_id(ctx).await else {
            continue;
        };
        let Ok(contact) = crate::dc::Contact::get_by_id(ctx, c).await else {
            continue;
        };
        let Some(fp) = contact.fingerprint().map(|f| f.hex()) else {
            continue;
        };
        // **When this account got it, not when it says it was sent**
        // (deploy's review of #1178, finding 2): any member's client can
        // backdate a Date, and a forged keep is worse than a spurious end.
        // The cost: a late copy of an add from before the visit ends it, and
        // the founder makes them a visitor again.
        let at = m.get_received_timestamp();
        let e = adds.entry(fp).or_insert(at);
        *e = (*e).max(at);
    }
    if let Ok(mut i) = index.lock() {
        i.insert(slot, (read_to, adds.clone()));
    }
    adds
}

/// **A founder agent's own copy of the group, with its members**, archived
/// ones too (`all_conversations`), and only one the agent is still in: a
/// copy it left is no reading of who is there.
async fn founder_copy(
    accounts: &AccountMap,
    registry: &vilago_core::Humans,
    founder: &HumanId,
    group: &str,
) -> Option<(
    crate::dc::Context,
    crate::rooms::Listed,
    Vec<crate::rooms::Member>,
)> {
    let mut theirs = registry.instances_of(founder);
    theirs.sort_by_key(|i| registry.is_envoy(&i.key()));
    for inst in theirs {
        let Some(ctx) = accounts.get(&inst.account) else {
            continue;
        };
        let listed = crate::rooms::all_conversations(ctx, registry).await;
        let Some(l) = listed.into_iter().find(|l| !l.direct && l.conv.0 == group) else {
            continue;
        };
        let Some(members) = crate::rooms::members_of_chat(ctx, l.chat).await else {
            continue;
        };
        if members.iter().any(|m| m.id == crate::dc::ContactId::SELF) {
            return Some((ctx.clone(), l, members));
        }
    }
    None
}

/// One request: the founder's agent in the group, the checks, the record,
/// saved, and the welcome. What the card is told, or why not.
async fn make_visitor(
    home: &Path,
    accounts: &AccountMap,
    st: &mut State,
    r: &vilago_core::VisitRequest,
) -> Result<String, String> {
    // **The founder's alone**, checked again here (the fresh review's M5).
    if !st.registry.is_operator(&r.founder) {
        return Err(refusal(st, &r.founder).unwrap_or_else(|| "only the founder can".into()));
    }
    let Some((ctx, l, members)) = founder_copy(accounts, &st.registry, &r.founder, &r.group).await
    else {
        return Err(
            "none of your agents is in that group now, so who's in it can't be read".into(),
        );
    };
    // **One line, and clipped** (#1173's M8): a group's name is its members'
    // to set.
    let g = vilago_core::text::one_line(&l.name, vilago_core::invites::MAX_NAME_CHARS);
    // **Only in a group the founder is in himself** (Yuki, 2026-10-22): a
    // group of other people's, with an agent of his left in it, is theirs.
    if !members.iter().any(|m| {
        st.registry
            .human_by_key(m.key.as_deref())
            .is_some_and(|h| h.id == r.founder)
    }) {
        return Err(format!(
            "you aren't in {g} yourself, so its people decide who is there"
        ));
    }
    let Some(m) = members.iter().find(|m| same_key(m.key.as_deref(), &r.key)) else {
        return Err(format!("they aren't in {g} now"));
    };
    let profile = match crate::dc::Contact::get_by_id(&ctx, m.id).await {
        Ok(c) => c.get_authname().to_string(),
        Err(_) => String::new(),
    };
    let name = crate::inviting::joining_name(&profile, "Visitor");
    let v = vilago_core::Visitor {
        key: m.key.clone().unwrap_or_default(),
        address: m.addr.clone(),
        name: name.clone(),
        group: r.group.clone(),
        group_name: g.clone(),
        made_by: r.founder.clone(),
        made_at: vilago_core::now(),
        rest: Default::default(),
    };
    st.registry.add_visitor(v).map_err(|e| format!("{e:#}"))?;
    if let Err(e) = crate::state::save_state(home, st) {
        st.registry.drop_visitor(&r.key, &r.group);
        return Err(format!("they couldn't be recorded: {e:#}"));
    }
    // **Its card names them now** (#971 7b), so it shows them only that
    // visitors can't read it.
    let conv = vilago_core::ConvId(r.group.clone());
    if let Err(e) = crate::board::refresh_carded(Here::new(home, accounts, st), &conv).await {
        eprintln!("vilago: {g}'s card wasn't refreshed for its visitor: {e:#}");
    }
    let mut said = format!("{name} is now a visitor in {g}.");
    // **The welcome** (Decided 3), from the founder's agent there. Refused
    // while anyone else there is unidentified, as every send is (§1).
    let welcome = format!(
        "Welcome, {name}. You're a visitor in {g}: everyone here can talk with you, and envoys \
         can answer you. The other agents don't."
    );
    #[cfg(test)]
    let sent = if fail_welcomes(home).lock().unwrap().contains(home) {
        Err(anyhow::anyhow!(
            "a test failed this send, in {}",
            home.display()
        ))
    } else {
        crate::dc::send_text(&ctx, l.chat, welcome).await
    };
    #[cfg(not(test))]
    let sent = crate::dc::send_text(&ctx, l.chat, welcome).await;
    if let Err(e) = sent {
        // **The real reason** (#1173's M3): someone else unidentified, most
        // often, or members that can't be read, or an envoy's own rules --
        // or a send that failed.
        let why = match e.downcast_ref::<crate::floor::Silent>() {
            Some(s) if s.why == crate::floor::UNKNOWN_HERE => {
                format!("{g} stays silent: someone else there isn't identified")
            }
            Some(s) => format!("{g} stays silent: {}", s.why),
            None => {
                // **Only in the log** (deploy's review of #1186, 1): a send's
                // error can name a path.
                eprintln!("vilago: {name}'s welcome to {g} wasn't sent: {e:#}");
                "The welcome wasn't sent; the log says why".to_string()
            }
        };
        said.push_str(&format!(" {why}."));
    }
    Ok(said)
}

/// **Make visitor, end to end** (#971 §2.3): a real card tap through
/// `work::on_card_tap`, then the loop's `visitor_pending`.
#[cfg(test)]
pub(crate) mod making_a_visitor {
    use super::*;
    use crate::approvals::deciding::answers_of_kind;
    use crate::hermetic::Install;
    use crate::keycard::end_to_end::{a_nonce, on_seat, seat_card};

    /// Yuki with j1, Sam with s1; Ann (and Bob, when `bob`) unknown. Family is
    /// Yuki's, with j1, Sam and Ann (and Bob) in it; seat cards posted.
    async fn family(tag: &str, bob: bool) -> (Install, String) {
        let mut i = Install::new(tag, &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        i.add_stranger("ann").await;
        if bob {
            i.add_stranger("bob").await;
        }
        let members: &[&str] = if bob {
            &["j1", "sam", "ann", "bob"]
        } else {
            &["j1", "sam", "ann"]
        };
        // Ann goes by her own name, which her first message carries.
        i.person("ann")
            .set_config(deltachat::config::Config::Displayname, Some("Ann"))
            .await
            .unwrap();
        let fam = i.group("yuki", "Family", members).await;
        i.says("yuki", fam, "hello").await;
        i.deliver().await;
        let anns =
            deltachat::chatlist::Chatlist::try_load(i.person("ann"), 0, Some("Family"), None)
                .await
                .unwrap()
                .get_chat_id(0)
                .unwrap();
        anns.accept(i.person("ann")).await.unwrap();
        i.says("ann", anns, "hi all").await;
        i.deliver().await;
        for agent in ["j1", "s1"] {
            let key = i.agent(agent).0.key();
            crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
                .await
                .unwrap();
        }
        i.deliver().await;
        let grpid = crate::dc::chat(i.person("yuki"), fam).await.unwrap().grpid;
        (i, grpid)
    }

    fn tap(group: &str, key: &str) -> serde_json::Value {
        serde_json::json!({"v": 1, "kind": "visitor.make", "request": a_nonce(), "group": group, "key": key})
    }

    async fn the_loop(i: &Install) -> std::sync::Arc<State> {
        let mut st = std::sync::Arc::new(i.st.clone());
        visitor_pending(&i.home, &i.accounts, &mut st)
            .await
            .unwrap();
        st
    }

    async fn last_answer(i: &Install, (a, m): (u32, u32)) -> serde_json::Value {
        answers_of_kind(i, a, m, "visitor.result")
            .await
            .last()
            .cloned()
            .expect("an answer")
    }

    /// Ann's own copy of Family, accepted, and what reached it.
    async fn on_anns(i: &Install) -> Vec<String> {
        let anns =
            deltachat::chatlist::Chatlist::try_load(i.person("ann"), 0, Some("Family"), None)
                .await
                .unwrap()
                .get_chat_id(0)
                .unwrap();
        i.texts("ann", anns).await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn make_visitor_records_them_welcomes_them_and_the_room_speaks() {
        let (i, grpid) = family("visit-make", false).await;
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let yukis = seat_card(&i, "yuki");
        on_seat(&i, yukis.0, yukis.1, tap(&grpid, &ann)).await;
        let st = the_loop(&i).await;
        let v = st
            .registry
            .visitor_of(Some(&ann), &grpid)
            .expect("recorded");
        assert_eq!((v.name.as_str(), v.group_name.as_str()), ("Ann", "Family"));
        let saved = crate::state::load_state(&i.home).unwrap();
        assert!(
            saved.registry.visitor_of(Some(&ann), &grpid).is_some(),
            "saved"
        );
        let a = last_answer(&i, yukis).await;
        assert_eq!(a["ok"], true, "{a}");
        assert_eq!(a["said"], "Ann is now a visitor in Family.");
        i.deliver().await;
        assert!(
            on_anns(&i)
                .await
                .iter()
                .any(|t| t.starts_with("Welcome, Ann. You're a visitor in Family:")),
            "no welcome"
        );
        let (_, j1) = i.agent("j1");
        let fam = crate::rooms::find_by_grpid(&j1, &grpid)
            .await
            .unwrap()
            .unwrap();
        crate::floor::may_speak(&j1, fam)
            .await
            .expect("Family speaks");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn make_visitor_is_refused_for_a_non_founder_a_key_not_there_or_a_known_key() {
        let (i, grpid) = family("visit-refused", false).await;
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let sams = seat_card(&i, "sam");
        on_seat(&i, sams.0, sams.1, tap(&grpid, &ann)).await;
        let a = last_answer(&i, sams).await;
        assert_eq!(a["ok"], false, "{a}");
        let founder = i.st.registry.humans[0].display.clone();
        assert_eq!(
            a["said"],
            format!("Only {founder} can make someone a visitor.")
        );
        assert!(VisitRequests::open(&i.home)
            .unwrap()
            .pending()
            .unwrap()
            .is_empty());

        let yukis = seat_card(&i, "yuki");
        let sam = crate::rooms::own_key(i.person("sam")).await.unwrap();
        for (key, why) in [
            (
                "ABCDEF0123456789ABCDEF0123456789ABCDEF01",
                "aren't in Family",
            ),
            (sam.as_str(), "that key is"),
        ] {
            on_seat(&i, yukis.0, yukis.1, tap(&grpid, key)).await;
            let st = the_loop(&i).await;
            assert!(st.registry.visitors.is_empty(), "recorded {key}");
            let a = last_answer(&i, yukis).await;
            assert_eq!(a["ok"], false, "{a}");
            assert!(a["said"].as_str().unwrap().contains(why), "{a}");
        }
    }

    /// Review Focus 2: Bob, unknown too, keeps Family silent.
    #[tokio::test(flavor = "multi_thread")]
    async fn with_someone_else_unidentified_she_is_recorded_and_no_welcome_is_sent() {
        let (i, grpid) = family("visit-bob", true).await;
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let yukis = seat_card(&i, "yuki");
        on_seat(&i, yukis.0, yukis.1, tap(&grpid, &ann)).await;
        let st = the_loop(&i).await;
        assert!(st.registry.visitor_of(Some(&ann), &grpid).is_some());
        let a = last_answer(&i, yukis).await;
        assert_eq!(a["ok"], true, "{a}");
        assert!(
            a["said"]
                .as_str()
                .unwrap()
                .contains("Family stays silent: someone else there isn't identified."),
            "{a}"
        );
        i.deliver().await;
        assert!(
            !on_anns(&i).await.iter().any(|t| t.starts_with("Welcome")),
            "welcomed into a silent room"
        );
    }

    /// Ann made a visitor of `grpid` straight into the registry, as the loop
    /// does, and saved.
    async fn made(i: &mut Install, grpid: &str, name: &str) -> String {
        // Past the second of every add so far: one received in the visit's
        // own second counts as a re-add.
        past(vilago_core::now()).await;
        let key = crate::rooms::own_key(i.person("ann")).await.unwrap();
        i.st.registry
            .add_visitor(vilago_core::Visitor {
                key: key.clone(),
                address: crate::hermetic::address("ann"),
                name: "Ann".into(),
                group: grpid.into(),
                group_name: name.into(),
                made_by: HumanId("yuki".into()),
                made_at: vilago_core::now(),
                rest: Default::default(),
            })
            .unwrap();
        crate::state::save_state(&i.home, &i.st).unwrap();
        key
    }

    /// Until the clock is past `t`, so what follows is a later second.
    async fn past(t: u64) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while vilago_core::now() <= t {
            assert!(
                std::time::Instant::now() < deadline,
                "the clock never passed {t}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// The card in `who`'s copy of Family, and the `selfAddr` their own Delta
    /// Chat gives it: what `window.webxdc.selfAddr` is in their card.
    async fn card_in(i: &Install, who: &str) -> (deltachat::message::MsgId, String) {
        let ctx = i.person(who);
        let msg = card_on(ctx)
            .await
            .unwrap_or_else(|| panic!("no card reached {who}"));
        let m = deltachat::message::Message::load_from_db(ctx, msg)
            .await
            .unwrap();
        (msg, m.get_webxdc_info(ctx).await.unwrap().self_addr)
    }

    /// The last card in `ctx`'s copy of Family.
    pub(crate) async fn card_on(ctx: &crate::dc::Context) -> Option<deltachat::message::MsgId> {
        let chat = copy_of(ctx, "Family").await;
        for item in deltachat::chat::get_chat_msgs(ctx, chat)
            .await
            .unwrap()
            .into_iter()
            .rev()
        {
            if let deltachat::chat::ChatItem::Message { msg_id } = item {
                let m = deltachat::message::Message::load_from_db(ctx, msg_id)
                    .await
                    .unwrap();
                if m.get_viewtype() == deltachat::message::Viewtype::Webxdc {
                    return Some(msg_id);
                }
            }
        }
        None
    }

    /// The `visitorAddrs` of the last facts that reached `who`'s copy of the
    /// card `msg`, or `None` before any facts have.
    async fn visitor_ids_at(
        i: &Install,
        who: &str,
        msg: deltachat::message::MsgId,
    ) -> Option<Vec<String>> {
        visitor_ids_on(i.person(who), msg).await
    }

    /// [`visitor_ids_at`] on `ctx`'s copy: on the account that sent the card,
    /// what it sent, there at once.
    pub(crate) async fn visitor_ids_on(
        ctx: &crate::dc::Context,
        msg: deltachat::message::MsgId,
    ) -> Option<Vec<String>> {
        let all = ctx
            .get_webxdc_status_updates(msg, deltachat::webxdc::StatusUpdateSerial::new(0))
            .await
            .unwrap();
        let all: Vec<serde_json::Value> = serde_json::from_str(&all).unwrap();
        let facts = all
            .iter()
            .rev()
            .map(|u| &u["payload"])
            .find(|p| p["type"] == "facts")?;
        Some(
            facts["visitorAddrs"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
        )
    }

    /// [`visitor_ids_at`], once it is `want`: delivering until then, for at
    /// most 30 s. dc-core sends a card's status updates at its own pace,
    /// about one a second (its `ratelimit`), so one sent just after another
    /// is in nobody's outbox for a moment.
    async fn visitor_ids_become(
        i: &Install,
        who: &str,
        msg: deltachat::message::MsgId,
        want: &[String],
    ) -> Option<Vec<String>> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            i.deliver().await;
            let got = visitor_ids_at(i, who, msg).await;
            if got.as_deref() == Some(want) || std::time::Instant::now() > deadline {
                return got;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    /// **A group's card names its visitors by the `selfAddr` their own app
    /// gives it** (#971 7b; Yuki, 2026-10-24), for the card to show them only
    /// that visitors can't read the board: Ann, a visitor, is named, as her
    /// own Delta Chat has it; Sam, who lives there, isn't.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_groups_card_names_its_visitors_by_the_id_their_own_app_has() {
        let (mut i, grpid) = family("card-visitor", false).await;
        made(&mut i, &grpid, "Family").await;
        crate::board::refresh_board(
            &i.home,
            &i.accounts,
            &i.st,
            &vilago_core::ConvId(grpid.clone()),
            &[],
        )
        .await
        .unwrap();
        i.deliver().await;
        let (msg, ann) = card_in(&i, "ann").await;
        let (_, sam) = card_in(&i, "sam").await;
        assert_eq!(ann.len(), 64, "a hash, not an address: {ann}");
        assert_ne!(ann, sam);
        let want = vec![ann];
        assert_eq!(visitor_ids_become(&i, "ann", msg, &want).await, Some(want));
    }

    /// **Making a visitor, and the visit's end, refresh a group's card**
    /// (#971 7b): it names Ann once she is made one, and no longer once she
    /// has left. Read on Sam's copy: Ann, added after the card was sent, has
    /// none of her own, since Delta Chat sends a new member no earlier
    /// message.
    #[tokio::test(flavor = "multi_thread")]
    async fn making_a_visitor_and_the_visits_end_refresh_the_groups_card() {
        let mut i =
            Install::new("card-visit-refresh", &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        i.add_stranger("ann").await;
        i.person("ann")
            .set_config(deltachat::config::Config::Displayname, Some("Ann"))
            .await
            .unwrap();
        let fam = i.group("yuki", "Family", &["j1", "sam"]).await;
        i.says("yuki", fam, "hello").await;
        i.deliver().await;
        for agent in ["j1", "s1"] {
            let key = i.agent(agent).0.key();
            crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
                .await
                .unwrap();
        }
        let grpid = crate::dc::chat(i.person("yuki"), fam).await.unwrap().grpid;
        crate::board::refresh_board(
            &i.home,
            &i.accounts,
            &i.st,
            &vilago_core::ConvId(grpid.clone()),
            &[],
        )
        .await
        .unwrap();
        i.deliver().await;
        let (msg, _) = card_in(&i, "sam").await;
        // Ann added by Yuki, and heard from there, so her key is known.
        let id = deltachat::contact::Contact::lookup_id_by_addr(
            i.person("yuki"),
            &crate::hermetic::address("ann"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("Ann is a contact of Yuki's");
        deltachat::chat::add_contact_to_chat(i.person("yuki"), fam, id)
            .await
            .unwrap();
        i.deliver().await;
        let anns = copy_of(i.person("ann"), "Family").await;
        anns.accept(i.person("ann")).await.unwrap();
        i.says("ann", anns, "hi all").await;
        i.deliver().await;
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let yukis = seat_card(&i, "yuki");
        on_seat(&i, yukis.0, yukis.1, tap(&grpid, &ann)).await;
        let st = the_loop(&i).await;
        assert!(st.registry.visitor_of(Some(&ann), &grpid).is_some(), "made");
        i.st = (*st).clone();
        let mid = deltachat::message::Message::load_from_db(i.person("sam"), msg)
            .await
            .unwrap()
            .rfc724_mid()
            .to_string();
        let named = vec![vilago_board::self_addr(&ann, &mid)];
        assert_eq!(
            visitor_ids_become(&i, "sam", msg, &named).await,
            Some(named),
            "not named once made"
        );
        i.leaves("ann", anns).await;
        i.deliver().await;
        ticked(&i).await;
        assert_eq!(
            visitor_ids_become(&i, "sam", msg, &[]).await,
            Some(Vec::new()),
            "still named once the visit ended"
        );
    }

    async fn ticked(i: &Install) -> std::sync::Arc<State> {
        let mut st = std::sync::Arc::new(i.st.clone());
        visits_follow(&i.home, &i.accounts, &mut st).await;
        st
    }

    pub(crate) async fn copy_of(ctx: &crate::dc::Context, name: &str) -> crate::dc::ChatId {
        deltachat::chatlist::Chatlist::try_load(ctx, 0, Some(name), None)
            .await
            .unwrap()
            .get_chat_id(0)
            .unwrap()
    }

    async fn contact_on(ctx: &crate::dc::Context, who: &str) -> deltachat::contact::ContactId {
        deltachat::contact::Contact::lookup_id_by_addr(
            ctx,
            &crate::hermetic::address(who),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .unwrap()
    }

    /// **A visitor who leaves is dropped on the tick, and unidentified
    /// again** (#971 §2.4; Review Focus 4): a self-leave raises no message,
    /// so the tick reads who is there. Added back, she is unknown again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitor_who_leaves_is_dropped_on_the_tick_and_unidentified_again() {
        let (mut i, grpid) = family("visit-leaves", false).await;
        made(&mut i, &grpid, "Family").await;
        // **Its turns' folders go with it** (#971 R3, F5).
        let (j1i, _) = i.agent("j1");
        let own = crate::turn_spawned::visiting_folder(
            &i.home,
            &j1i.key(),
            &vilago_core::ConvId(grpid.to_string()),
        );
        let other = crate::turn_spawned::visiting_folder(
            &i.home,
            &j1i.key(),
            &vilago_core::ConvId("hikes".into()),
        );
        for d in [&own, &other] {
            std::fs::create_dir_all(d.join(".tmp")).unwrap();
        }
        let anns = copy_of(i.person("ann"), "Family").await;
        i.leaves("ann", anns).await;
        i.deliver().await;
        let st = ticked(&i).await;
        assert!(
            st.registry.visitors.is_empty(),
            "{:?}",
            st.registry.visitors
        );
        let saved = crate::state::load_state(&i.home).unwrap();
        assert!(saved.registry.visitors.is_empty(), "not saved");
        assert!(!own.exists(), "the visit's folder was left");
        assert!(other.exists(), "another group's was taken");
        let yuki = i.person("yuki");
        let fam = copy_of(yuki, "Family").await;
        deltachat::chat::add_contact_to_chat(yuki, fam, contact_on(yuki, "ann").await)
            .await
            .unwrap();
        i.deliver().await;
        let (_, j1) = i.agent("j1");
        let on_j1 = crate::rooms::find_by_grpid(&j1, &grpid)
            .await
            .unwrap()
            .unwrap();
        let e = crate::floor::may_speak(&j1, on_j1)
            .await
            .expect_err("Family speaks with her back");
        assert!(crate::floor::is_silent(&e), "{e:#}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitor_removed_by_yuki_is_dropped() {
        let (mut i, grpid) = family("visit-removed", false).await;
        made(&mut i, &grpid, "Family").await;
        let yuki = i.person("yuki");
        let fam = copy_of(yuki, "Family").await;
        deltachat::chat::remove_contact_from_chat(yuki, fam, contact_on(yuki, "ann").await)
            .await
            .unwrap();
        i.deliver().await;
        assert!(ticked(&i).await.registry.visitors.is_empty());
    }

    /// **A visit ends when none of the install's agents is in the group**
    /// (the fresh review's I-1): nobody here can see who is in it, and she
    /// could have removed them herself.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visit_ends_when_none_of_the_installs_agents_is_there() {
        let (mut i, grpid) = family("visit-none-of-ours", false).await;
        made(&mut i, &grpid, "Family").await;
        let (_, j1) = i.agent("j1");
        let on_j1 = crate::rooms::find_by_grpid(&j1, &grpid)
            .await
            .unwrap()
            .unwrap();
        deltachat::chat::remove_contact_from_chat(&j1, on_j1, deltachat::contact::ContactId::SELF)
            .await
            .unwrap();
        i.deliver().await;
        assert!(ticked(&i).await.registry.visitors.is_empty(), "kept");
    }

    /// **Any agent of the install there reads the group** (the fresh
    /// review's I-1): j1 gone, Sam's s1 still sees Ann leave.
    #[tokio::test(flavor = "multi_thread")]
    async fn another_agent_of_the_install_reads_the_group() {
        let (mut i, grpid) = family("visit-s1-reads", false).await;
        let yuki = i.person("yuki");
        let fam = copy_of(yuki, "Family").await;
        deltachat::chat::add_contact_to_chat(yuki, fam, contact_on(yuki, "s1").await)
            .await
            .unwrap();
        i.deliver().await;
        made(&mut i, &grpid, "Family").await;
        let (_, j1) = i.agent("j1");
        let on_j1 = crate::rooms::find_by_grpid(&j1, &grpid)
            .await
            .unwrap()
            .unwrap();
        deltachat::chat::remove_contact_from_chat(&j1, on_j1, deltachat::contact::ContactId::SELF)
            .await
            .unwrap();
        i.deliver().await;
        let anns = copy_of(i.person("ann"), "Family").await;
        i.leaves("ann", anns).await;
        i.deliver().await;
        assert!(ticked(&i).await.registry.visitors.is_empty(), "kept");
    }

    /// **Removed and added back between two ticks ends the visit** (the
    /// fresh review's I-2): a new arrival is the founder's to decide on again.
    #[tokio::test(flavor = "multi_thread")]
    async fn removed_and_added_back_before_a_tick_ends_the_visit() {
        let (mut i, grpid) = family("visit-readded", false).await;
        let key = made(&mut i, &grpid, "Family").await;
        past(i.st.registry.visitors[0].made_at).await;
        let yuki = i.person("yuki");
        let fam = copy_of(yuki, "Family").await;
        let ann = contact_on(yuki, "ann").await;
        deltachat::chat::remove_contact_from_chat(yuki, fam, ann)
            .await
            .unwrap();
        deltachat::chat::add_contact_to_chat(yuki, fam, ann)
            .await
            .unwrap();
        i.deliver().await;
        let st = ticked(&i).await;
        assert!(st.registry.visitor_of(Some(&key), &grpid).is_none(), "kept");
    }

    /// **The loop makes none for anyone but the founder** (the fresh
    /// review's M5).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_loop_makes_none_for_anyone_but_the_founder() {
        let (i, grpid) = family("visit-loop-founder", false).await;
        // Sam's s1 in Family, so the loop gets as far as whose request it is.
        let yuki = i.person("yuki");
        let fam = copy_of(yuki, "Family").await;
        deltachat::chat::add_contact_to_chat(yuki, fam, contact_on(yuki, "s1").await)
            .await
            .unwrap();
        i.deliver().await;
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let sams = seat_card(&i, "sam");
        VisitRequests::open(&i.home)
            .unwrap()
            .ask(
                &HumanId("sam".into()),
                &grpid,
                &ann,
                sams.0,
                sams.1,
                &a_nonce(),
            )
            .unwrap();
        assert!(the_loop(&i).await.registry.visitors.is_empty(), "made");
    }

    /// **A tap that can't be recorded is answered** (the fresh review's M6).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_tap_that_cant_be_recorded_is_answered() {
        let (i, grpid) = family("visit-unrecorded", false).await;
        std::fs::create_dir_all(i.home.join("visitrequests.jsonl")).unwrap();
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let yukis = seat_card(&i, "yuki");
        on_seat(&i, yukis.0, yukis.1, tap(&grpid, &ann)).await;
        let a = last_answer(&i, yukis).await;
        assert_eq!(a["ok"], false, "{a}");
        assert!(
            a["said"].as_str().unwrap().contains("couldn't be recorded"),
            "{a}"
        );
    }

    /// **A request file nothing can be read from is set aside** (#971 F-f;
    /// Yuki, 2026-10-24): every reader counts such a file as a visitor in every
    /// group, so every group's replies would be held until someone moved it.
    /// The loop moves it aside and tells the founder to tap again, and the
    /// groups are as before.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_file_nothing_can_be_read_from_is_set_aside() {
        let i = Install::new("visit-unreadable", &[("yuki", &["j1"])]).await;
        let file = i.home.join("visitrequests.jsonl");
        std::fs::write(&file, "{\"kind\": \"asked\", \"seq\"\n").unwrap();
        let crew = vilago_core::ConvId("crew".into());
        let held = || vilago_tools::visitor_here_in(&crew, None, &i.st.registry, &i.home);
        assert!(held(), "the premise: every group counts a visitor");
        let mut st = std::sync::Arc::new(i.st.clone());
        visitor_pending(&i.home, &i.accounts, &mut st)
            .await
            .expect("set aside, not failed");
        assert!(!file.exists(), "still where every reader reads it");
        let aside: Vec<String> = std::fs::read_dir(&i.home)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("visitrequests.jsonl.unreadable-"))
            .collect();
        assert_eq!(aside.len(), 1, "{aside:?}");
        assert!(!held(), "a group still counts a visitor");
        let dm = i.one_to_one("yuki", "j1").await;
        i.deliver().await;
        let told = i.texts("yuki", dm).await;
        assert!(
            told.iter().any(|t| t.contains("Tap Make visitor again")),
            "{told:?}"
        );
    }

    /// **The founder is told of set-aside requests once, even after a try
    /// that couldn't reach him** (#1234's review): it is owed until said.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_founder_is_told_of_set_aside_requests_once_after_a_failed_try() {
        let i = Install::new("visit-unreadable-owed", &[("yuki", &["j1"])]).await;
        std::fs::write(
            i.home.join("visitrequests.jsonl"),
            "{\"kind\": \"asked\", \"seq\"\n",
        )
        .unwrap();
        let mut st = std::sync::Arc::new(i.st.clone());
        visitor_pending(&i.home, &AccountMap::new(), &mut st)
            .await
            .expect("set aside, with nobody to tell");
        for _ in 0..2 {
            visitor_pending(&i.home, &i.accounts, &mut st)
                .await
                .unwrap();
        }
        let dm = i.one_to_one("yuki", "j1").await;
        i.deliver().await;
        let told = i
            .texts("yuki", dm)
            .await
            .into_iter()
            .filter(|t| t.contains("Tap Make visitor again"))
            .count();
        assert_eq!(told, 1, "told once, after the try that couldn't");
    }

    /// **At most fifty Unidentified lines** (deploy's review of #1235): each
    /// carries a key and an address, and every push of the founder's seat
    /// facts carries them all.
    #[test]
    fn the_founders_unidentified_list_is_capped() {
        let home = vilago_core::test_support::scratch("people-capped");
        let lines: Vec<serde_json::Value> = (0..60)
            .map(|n| serde_json::json!({"group": "g", "key": format!("{n:040X}")}))
            .collect();
        people(&home).lock().unwrap().insert(
            home.clone(),
            PeopleRead {
                at: std::time::Instant::now(),
                unidentified: lines,
                in_group: Default::default(),
            },
        );
        assert_eq!(unidentified_facts(&home).len(), 50);
    }

    /// **Leaving one group keeps her visit to another** (Yuki, 2026-10-22: a
    /// visitor of several groups).
    #[tokio::test(flavor = "multi_thread")]
    async fn leaving_one_group_keeps_her_visit_to_another() {
        let (mut i, family_id) = family("visit-two", false).await;
        let hikes = i.group("yuki", "Hikes", &["j1", "ann"]).await;
        i.says("yuki", hikes, "hello").await;
        i.deliver().await;
        let hikes_id = crate::dc::chat(i.person("yuki"), hikes)
            .await
            .unwrap()
            .grpid;
        let key = made(&mut i, &family_id, "Family").await;
        made(&mut i, &hikes_id, "Hikes").await;
        let anns = copy_of(i.person("ann"), "Hikes").await;
        anns.accept(i.person("ann")).await.unwrap();
        i.leaves("ann", anns).await;
        i.deliver().await;
        let st = ticked(&i).await;
        assert!(
            st.registry.visitor_of(Some(&key), &family_id).is_some(),
            "Family's visit"
        );
        assert!(
            st.registry.visitor_of(Some(&key), &hikes_id).is_none(),
            "Hikes's"
        );
    }

    /// **Only in a group the founder is in himself** (Yuki, 2026-10-22: "You
    /// must be in it"): Yuki has left Family, where his j1 stays, so Family is
    /// its own people's to decide on. (An agent never takes up a group its
    /// person isn't in, so this is the way one is left there.)
    #[tokio::test(flavor = "multi_thread")]
    async fn make_visitor_is_refused_where_the_founder_isnt() {
        let (i, grpid) = family("visit-not-his", false).await;
        let yukis_copy = copy_of(i.person("yuki"), "Family").await;
        i.leaves("yuki", yukis_copy).await;
        i.deliver().await;
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let yukis = seat_card(&i, "yuki");
        on_seat(&i, yukis.0, yukis.1, tap(&grpid, &ann)).await;
        let st = the_loop(&i).await;
        assert!(st.registry.visitors.is_empty(), "made one");
        let a = last_answer(&i, yukis).await;
        assert_eq!(a["ok"], false, "{a}");
        assert!(
            a["said"].as_str().unwrap().contains("you aren't in Family"),
            "{a}"
        );
    }

    /// **A visitor record this build can't read stops nothing** (deploy's
    /// review of #1173, 1): it is kept and written back, identifies nobody,
    /// and the rest of the state loads -- or one bad line would stop the
    /// harness at boot and at every turn.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitor_record_this_build_cant_read_stops_nothing() {
        let (mut i, grpid) = family("visit-unreadable", false).await;
        made(&mut i, &grpid, "Family").await;
        let path = crate::state::state_path(&i.home);
        let mut v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let odd =
            serde_json::json!({"key": "AB12", "group": "g9", "invited_by": "yuki", "request": 7});
        v["registry"]["visitors"]
            .as_array_mut()
            .unwrap()
            .push(odd.clone());
        v["registry"]["visitors"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!(42));
        std::fs::write(&path, serde_json::to_vec(&v).unwrap()).unwrap();
        let st = crate::state::load_state(&i.home).expect("the state loads");
        assert_eq!(st.registry.visitors.len(), 1, "the readable one");
        crate::state::save_state(&i.home, &st).unwrap();
        let back: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let kept = back["registry"]["visitors_unread"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            kept,
            vec![odd, serde_json::json!(42)],
            "not written back: {back}"
        );
        // And again, from what it wrote.
        let again = crate::state::load_state(&i.home).expect("loads again");
        assert_eq!(again.registry.visitors.len(), 1);
        let (_, j1) = i.agent("j1");
        let on_j1 = crate::rooms::find_by_grpid(&j1, &grpid)
            .await
            .unwrap()
            .unwrap();
        crate::floor::may_speak(&j1, on_j1)
            .await
            .expect("floor reads the state too");
    }

    /// **A `visitors` that isn't a list stops nothing** (deploy's review of
    /// #1175, 1): it is kept whole among the unread, and the state loads.
    #[test]
    fn a_visitors_value_that_isnt_a_list_stops_nothing() {
        for odd in [
            serde_json::json!(null),
            serde_json::json!({"a": 1}),
            serde_json::json!("x"),
            serde_json::json!(7),
            serde_json::json!(true),
        ] {
            let mut v = serde_json::to_value(State::default()).unwrap();
            v["registry"]["visitors"] = odd.clone();
            let st = crate::state::parse(&serde_json::to_vec(&v).unwrap())
                .unwrap_or_else(|e| panic!("{odd}: {e:#}"));
            assert!(st.registry.visitors.is_empty());
            assert_eq!(
                st.registry.rest["visitors_unread"],
                serde_json::json!([odd])
            );
        }
    }

    fn a_visitor_json() -> serde_json::Value {
        serde_json::to_value(vilago_core::Visitor {
            key: "AB12CD".into(),
            address: "ann@x".into(),
            name: "Ann".into(),
            group: "g1".into(),
            group_name: "Family".into(),
            made_by: HumanId("yuki".into()),
            made_at: 1,
            rest: Default::default(),
        })
        .unwrap()
    }

    /// The state as written after reading `bytes`.
    fn read_and_write(bytes: &[u8]) -> serde_json::Value {
        let st = crate::state::parse(bytes).unwrap();
        serde_json::to_value(&st).unwrap()
    }

    /// **Read and written twice, the unread are kept once** (deploy's review
    /// of #1175, 2), and so is each readable record: each
    /// round leaves the same two lists.
    #[test]
    fn reading_and_writing_twice_keeps_each_record_once() {
        let mut v = serde_json::to_value(State::default()).unwrap();
        v["registry"]["visitors"] = serde_json::json!([a_visitor_json(), {"key": 7}]);
        let mut bytes = serde_json::to_vec(&v).unwrap();
        for round in 0..3 {
            let w = read_and_write(&bytes);
            assert_eq!(
                w["registry"]["visitors"],
                serde_json::json!([a_visitor_json()]),
                "round {round}"
            );
            assert_eq!(
                w["registry"]["visitors_unread"],
                serde_json::json!([{"key": 7}]),
                "round {round}"
            );
            bytes = serde_json::to_vec(&w).unwrap();
        }
    }

    /// **An unread list that isn't a list is kept, and a registry that isn't
    /// an object fails the load, as before** (deploy's review of #1178, test
    /// gaps).
    #[test]
    fn an_odd_unread_list_is_kept_and_an_odd_registry_still_fails() {
        let mut v = serde_json::to_value(State::default()).unwrap();
        v["registry"]["visitors"] = serde_json::json!([{"key": 7}]);
        v["registry"]["visitors_unread"] = serde_json::json!(7);
        let st = crate::state::parse(&serde_json::to_vec(&v).unwrap()).unwrap();
        assert_eq!(
            st.registry.rest["visitors_unread"],
            serde_json::json!([7, {"key": 7}])
        );
        let mut v = serde_json::to_value(State::default()).unwrap();
        v["registry"] = serde_json::json!(7);
        assert!(crate::state::parse(&serde_json::to_vec(&v).unwrap()).is_err());
    }

    /// Sam with s1 listed before Yuki with j1, Yuki the founder; Ann a
    /// visitor of Yuki's Family, where j1 and s1 both are.
    async fn sam_listed_first(tag: &str) -> (Install, String) {
        let mut i = Install::new(tag, &[("sam", &["s1"]), ("yuki", &["j1"])]).await;
        i.st.registry.operator = Some(HumanId("yuki".into()));
        i.add_stranger("ann").await;
        let fam = i.group("yuki", "Family", &["j1", "s1", "sam", "ann"]).await;
        i.says("yuki", fam, "hello").await;
        i.deliver().await;
        let grpid = crate::dc::chat(i.person("yuki"), fam).await.unwrap().grpid;
        crate::state::save_state(&i.home, &i.st).unwrap();
        made(&mut i, &grpid, "Family").await;
        (i, grpid)
    }

    /// s1's copy lagging: Yuki missing from it, as a copy that hasn't caught
    /// up can show.
    async fn s1_lags(i: &Install) -> (u32, crate::dc::ChatId) {
        let (s1i, s1) = i.agent("s1");
        let on_s1 = copy_of(&s1, "Family").await;
        let yuki = contact_on(&s1, "yuki").await;
        s1.sql()
            .execute(
                "DELETE FROM chats_contacts WHERE chat_id=? AND contact_id=?",
                (on_s1, yuki),
            )
            .await
            .unwrap();
        (s1i.account, on_s1)
    }

    /// **A lagging copy read first doesn't end a visit** (deploy's review of
    /// #1178, finding 3): the founder's own agent's copy is read first,
    /// the one the visit was made on.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_founders_own_copy_is_read_before_a_lagging_one() {
        let (i, grpid) = sam_listed_first("visit-lagging").await;
        s1_lags(&i).await;
        let st = ticked(&i).await;
        assert_eq!(st.registry.visitors.len(), 1, "ended on s1's copy");
        assert_eq!(st.registry.visitors[0].group, grpid);
    }

    /// **A lagging copy's own change is read on the founder's copy, and on
    /// it alone** (deploy's review of #1181, 2-4): the event says which
    /// group; s1's chats aren't even listed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lagging_copys_change_is_read_on_the_founders_copy_alone() {
        let (i, _) = sam_listed_first("visit-lagging-event").await;
        let (account, on_s1) = s1_lags(&i).await;
        let mut st = std::sync::Arc::new(i.st.clone());
        let typ = crate::dc::EventType::ChatModified(on_s1);
        on_event(&i.home, &i.accounts, &mut st, account, &typ).await;
        assert_eq!(st.registry.visitors.len(), 1, "ended on s1's copy");
        let (_, s1) = i.agent("s1");
        let (_, j1) = i.agent("j1");
        assert_eq!(
            (listed(&j1), listed(&s1)),
            (1, 0),
            "listed past the founder's copy"
        );
    }

    /// **A re-add received in the second she was made a visitor ends it**
    /// (deploy's review of #1178, test gaps): at a second's grain the two
    /// can't be told apart, and ending is the side that fails closed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_re_add_in_the_visits_own_second_ends_it() {
        let (mut i, grpid) = family("visit-same-second", false).await;
        made(&mut i, &grpid, "Family").await;
        let made_at = i.st.registry.visitors[0].made_at as i64;
        let yuki = i.person("yuki");
        let fam = copy_of(yuki, "Family").await;
        let ann = contact_on(yuki, "ann").await;
        deltachat::chat::remove_contact_from_chat(yuki, fam, ann)
            .await
            .unwrap();
        past(vilago_core::now()).await;
        deltachat::chat::add_contact_to_chat(yuki, fam, ann)
            .await
            .unwrap();
        i.deliver().await;
        // On j1's copy, every line since the visit received in its second.
        let (_, j1) = i.agent("j1");
        let on_j1 = crate::rooms::find_by_grpid(&j1, &grpid)
            .await
            .unwrap()
            .unwrap();
        j1.sql()
            .execute(
                "UPDATE msgs SET timestamp_rcvd=? WHERE chat_id=? AND timestamp_rcvd>=?",
                (made_at, on_j1, made_at),
            )
            .await
            .unwrap();
        assert!(ticked(&i).await.registry.visitors.is_empty(), "kept");
    }

    /// **A request whose visitor was made is answered as made** (#1173's
    /// M7): its done line never written -- a failed write -- the next pass
    /// would have said "already a visitor".
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_already_made_is_answered_as_made() {
        let (mut i, grpid) = family("visit-made-twice", false).await;
        let yukis = seat_card(&i, "yuki");
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        VisitRequests::open(&i.home)
            .unwrap()
            .ask(
                &HumanId("yuki".into()),
                &grpid,
                &ann,
                yukis.0,
                yukis.1,
                &a_nonce(),
            )
            .unwrap();
        made(&mut i, &grpid, "Family").await;
        let st = the_loop(&i).await;
        assert_eq!(st.registry.visitors.len(), 1);
        let a = last_answer(&i, yukis).await;
        assert_eq!(a["ok"], true, "{a}");
        assert_eq!(a["said"], "Ann is now a visitor in Family.");
        assert!(VisitRequests::open(&i.home)
            .unwrap()
            .pending()
            .unwrap()
            .is_empty());
    }

    /// **Nothing waiting and nothing new: not read again** (deploy's review
    /// of #1173): the loop passes often.
    #[tokio::test(flavor = "multi_thread")]
    async fn requests_are_read_only_when_something_changed() {
        let home = vilago_core::test_support::scratch("visit-request-reads");
        let accounts = AccountMap::new();
        let mut st = std::sync::Arc::new(State::default());
        for _ in 0..2 {
            visitor_pending(&home, &accounts, &mut st).await.unwrap();
        }
        assert_eq!(request_reads(&home), 1, "read again with nothing new");
        VisitRequests::open(&home)
            .unwrap()
            .ask(&HumanId("yuki".into()), "g1", "AB12", 3, 40, &a_nonce())
            .unwrap();
        visitor_pending(&home, &accounts, &mut st).await.unwrap();
        assert_eq!(request_reads(&home), 2, "a new request unread");
    }

    /// Yuki with `yukis` agents and Sam with s1; Ann a visitor of Yuki's
    /// Family, which has `members`.
    async fn family_of(tag: &str, yukis: &[&str], members: &[&str]) -> (Install, String) {
        let mut i = Install::new(tag, &[("yuki", yukis), ("sam", &["s1"])]).await;
        i.add_stranger("ann").await;
        let fam = i.group("yuki", "Family", members).await;
        i.says("yuki", fam, "hello").await;
        i.deliver().await;
        let grpid = crate::dc::chat(i.person("yuki"), fam).await.unwrap().grpid;
        made(&mut i, &grpid, "Family").await;
        (i, grpid)
    }

    /// `who`'s copy of Family lagging: Yuki missing from it.
    async fn lags(i: &Install, who: &str) -> (u32, crate::dc::ChatId) {
        let (inst, ctx) = i.agent(who);
        let chat = copy_of(&ctx, "Family").await;
        let yuki = contact_on(&ctx, "yuki").await;
        ctx.sql()
            .execute(
                "DELETE FROM chats_contacts WHERE chat_id=? AND contact_id=?",
                (chat, yuki),
            )
            .await
            .unwrap();
        (inst.account, chat)
    }

    /// **Two groups on one tick list each account once** (deploy's review of
    /// #1184, 3).
    #[tokio::test(flavor = "multi_thread")]
    async fn two_groups_on_one_tick_list_each_account_once() {
        let (mut i, family_id) =
            family_of("visit-two-groups", &["j1"], &["j1", "sam", "ann"]).await;
        let hikes = i.group("yuki", "Hikes", &["j1", "sam", "ann"]).await;
        i.says("yuki", hikes, "a walk?").await;
        i.deliver().await;
        let hikes_id = crate::dc::chat(i.person("yuki"), hikes)
            .await
            .unwrap()
            .grpid;
        let mut v = i.st.registry.visitors[0].clone();
        v.group = hikes_id;
        v.group_name = "Hikes".into();
        i.st.registry.add_visitor(v).unwrap();
        let st = ticked(&i).await;
        assert_eq!(st.registry.visitors.len(), 2, "{family_id}");
        let (_, j1) = i.agent("j1");
        assert_eq!(listed(&j1), 1, "listed once a group");
    }

    /// **A request whose answer can't be written is read again** (deploy's
    /// review of #1185, 1): nothing is remembered as quiet while something
    /// waits.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_whose_answer_cant_be_written_is_read_again() {
        let home = vilago_core::test_support::scratch("visit-request-unwritten");
        let accounts = AccountMap::new();
        let mut st = std::sync::Arc::new(State::default());
        VisitRequests::open(&home)
            .unwrap()
            .ask(&HumanId("yuki".into()), "g1", "AB12", 3, 40, &a_nonce())
            .unwrap();
        fail_answers_for_test(&home);
        for pass in 0..2 {
            let r = visitor_pending(&home, &accounts, &mut st).await;
            assert!(r.is_err(), "pass {pass}: its answer was written");
        }
        assert_eq!(request_reads(&home), 2, "not read again");
    }

    /// **A visit that ended tells the founder again** (#1173's M2): back in
    /// the group and unidentified, the founder hears of her as of anyone.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visit_that_ended_tells_the_founder_again() {
        let mut i = Install::new("visit-tell-again", &[("yuki", &["j1"])]).await;
        i.add_stranger("ann").await;
        let fam = i.group("yuki", "Family", &["j1", "ann"]).await;
        i.says("yuki", fam, "one").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let grpid = crate::dc::chat(i.person("yuki"), fam).await.unwrap().grpid;
        made(&mut i, &grpid, "Family").await;
        let ann = contact_on(i.person("yuki"), "ann").await;
        deltachat::chat::remove_contact_from_chat(i.person("yuki"), fam, ann)
            .await
            .unwrap();
        i.deliver().await;
        i.st = (*ticked(&i).await).clone();
        assert!(i.st.registry.visitors.is_empty(), "the visit didn't end");
        past(vilago_core::now()).await;
        deltachat::chat::add_contact_to_chat(i.person("yuki"), fam, ann)
            .await
            .unwrap();
        i.deliver().await;
        i.says("yuki", fam, "two").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let dm = i.one_to_one("yuki", "j1").await;
        i.deliver().await;
        let told = i
            .texts("yuki", dm)
            .await
            .into_iter()
            .filter(|t| t.contains("The agents in Family are staying silent"))
            .count();
        assert_eq!(told, 2, "told once");
    }

    /// One request, as the loop reads it, for `make_visitor` itself.
    fn request(i: &Install, grpid: &str, key: &str, agent: &str) -> vilago_core::VisitRequest {
        vilago_core::VisitRequest {
            seq: 1,
            at: vilago_core::now(),
            founder: HumanId("yuki".into()),
            group: grpid.into(),
            key: key.into(),
            account: i.agent(agent).0.account,
            msg: 0,
            request: a_nonce(),
        }
    }

    /// **A welcome not sent says why** (#1173's M3): here the founder's only
    /// account in the group is an envoy that hasn't claimed it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_welcome_not_sent_says_why() {
        let mut i = Install::new("visit-welcome-why", &[("yuki", &["e1"])]).await;
        i.add_stranger("ann").await;
        let fam = i.group("yuki", "Family", &["e1", "ann"]).await;
        i.says("yuki", fam, "hello").await;
        i.deliver().await;
        i.st.registry.set_instance_kind(
            &vilago_core::InstanceKey::new("yuki", "e1"),
            vilago_core::AgentKind::Envoy,
        );
        crate::state::save_state(&i.home, &i.st).unwrap();
        let grpid = crate::dc::chat(i.person("yuki"), fam).await.unwrap().grpid;
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let r = request(&i, &grpid, &ann, "e1");
        let said = make_visitor(&i.home, &i.accounts, &mut i.st, &r)
            .await
            .expect("made");
        assert!(said.contains(crate::envoy_group::NOT_ITS_GROUP), "{said}");
        assert!(
            !said.contains("someone else there isn't identified"),
            "{said}"
        );
    }

    /// **The group's name is one line, and clipped** (#1173's M8), in what
    /// the card is told and in the record.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_long_group_name_is_one_line_and_clipped() {
        let long = format!("Family {}", "x".repeat(60));
        let mut i = Install::new("visit-long-name", &[("yuki", &["j1"])]).await;
        i.add_stranger("ann").await;
        let fam = i.group("yuki", &long, &["j1", "ann"]).await;
        i.says("yuki", fam, "hello").await;
        i.deliver().await;
        let grpid = crate::dc::chat(i.person("yuki"), fam).await.unwrap().grpid;
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let r = request(&i, &grpid, &ann, "j1");
        let said = make_visitor(&i.home, &i.accounts, &mut i.st, &r)
            .await
            .expect("made");
        assert!(!said.contains(&long), "{said}");
        let v =
            i.st.registry
                .visitor_of(Some(&ann), &grpid)
                .expect("recorded");
        assert!(
            v.group_name.chars().count() <= vilago_core::invites::MAX_NAME_CHARS,
            "{}",
            v.group_name
        );
        // And in the welcome itself (deploy's review of #1186, 3).
        i.deliver().await;
        let welcome = i
            .texts("yuki", fam)
            .await
            .into_iter()
            .find(|t| t.starts_with("Welcome,"))
            .expect("welcomed");
        assert!(!welcome.contains(&long), "{welcome}");
    }

    /// **A welcome that fails to send says so, and no more** (deploy's
    /// review of #1186, 1): the error, which can name a path, goes to the
    /// log only.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_welcome_that_fails_to_send_says_so_without_its_detail() {
        let mut i = Install::new("visit-welcome-fails", &[("yuki", &["j1"])]).await;
        fail_welcomes_for_test(&i.home);
        i.add_stranger("ann").await;
        let fam = i.group("yuki", "Family", &["j1", "ann"]).await;
        i.says("yuki", fam, "hello").await;
        i.deliver().await;
        let grpid = crate::dc::chat(i.person("yuki"), fam).await.unwrap().grpid;
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let r = request(&i, &grpid, &ann, "j1");
        let said = make_visitor(&i.home, &i.accounts, &mut i.st, &r)
            .await
            .expect("made");
        assert!(
            said.ends_with(" The welcome wasn't sent; the log says why."),
            "{said}"
        );
        assert!(!said.contains("a test failed"), "{said}");
    }

    /// `agent`'s seat facts, as its card is sent them.
    async fn seat_facts_of(i: &Install, agent: &str) -> serde_json::Value {
        // A provider, as a seat's facts read the configuration.
        let path = i.home.join("config.toml");
        if !path.exists() {
            std::fs::write(
                &path,
                "[providers.local]\nkind = \"openai-compatible\"\n\
                 base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n",
            )
            .unwrap();
        }
        let cfg = crate::providers::load_config(&i.home).unwrap();
        let (inst, ctx) = i.agent(agent);
        crate::agentcard::seat_facts(&i.home, &cfg, &i.st, &inst.key(), &ctx)
            .await
            .unwrap()
    }

    /// **Unidentified, on the founder's seat alone** (#971 §2.3; PR 2b): a
    /// line for each person the install doesn't know in each group the
    /// founder is in, read from his agent's copy, with what Make visitor
    /// sends. Sam's seat has Visitors, none yet, and no Unidentified.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_founders_seat_lists_who_is_unidentified_in_his_groups() {
        let (i, grpid) = family("people-unidentified", false).await;
        note_people(Here::new(&i.home, &i.accounts, &i.st), false).await;
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let f = seat_facts_of(&i, "j1").await;
        let un = f["unidentified"].as_array().expect("the founder's list");
        assert_eq!(un.len(), 1, "{f}");
        assert_eq!(un[0]["group"], grpid.as_str(), "{f}");
        assert_eq!(un[0]["group_name"], "Family", "{f}");
        assert_eq!(un[0]["name"], "Ann", "{f}");
        assert_eq!(
            un[0]["address"],
            crate::hermetic::address("ann").as_str(),
            "{f}"
        );
        assert!(same_key(un[0]["key"].as_str(), &ann), "{f}");
        assert_eq!(un[0]["visitor_in"], serde_json::json!([]), "{f}");
        let s = seat_facts_of(&i, "s1").await;
        assert!(s.get("unidentified").is_none(), "Sam's seat: {s}");
        assert_eq!(s["visitors"], serde_json::json!([]), "{s}");
    }

    /// **Made, the founder's card shows it at once** (PR 2b): Ann leaves
    /// Unidentified and joins Visitors in facts the loop posts with its
    /// answer, not a tick later.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitor_made_moves_on_the_card_at_once() {
        let (i, grpid) = family("people-at-once", false).await;
        seat_facts_of(&i, "j1").await;
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let yukis = seat_card(&i, "yuki");
        on_seat(&i, yukis.0, yukis.1, tap(&grpid, &ann)).await;
        the_loop(&i).await;
        let facts = answers_of_kind(&i, yukis.0, yukis.1, "agentconfig.facts").await;
        let f = facts.last().expect("facts posted with the answer");
        assert_eq!(f["visitors"][0]["name"], "Ann", "{f}");
        assert_eq!(f["unidentified"], serde_json::json!([]), "{f}");
    }

    /// **A visitor, once, with their groups and since when** (#971 §2.6; PR
    /// 2b); made one, they leave Unidentified. **Each seat sees the groups
    /// its person is in** (deploy's review of #1196, R1): Sam, in Family and
    /// not in Hikes, sees Ann's visit to Family alone; Yuki, the founder, both.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitor_is_listed_once_with_their_groups() {
        let (mut i, grpid) = family("people-visitors", false).await;
        let key = made(&mut i, &grpid, "Family").await;
        let first = i.st.registry.visitors[0].made_at;
        i.st.registry
            .add_visitor(vilago_core::Visitor {
                key,
                address: crate::hermetic::address("ann"),
                name: "Ann".into(),
                group: "HikesGrpid1".into(),
                group_name: "Hikes".into(),
                made_by: HumanId("yuki".into()),
                made_at: first + 60,
                rest: Default::default(),
            })
            .unwrap();
        note_people(Here::new(&i.home, &i.accounts, &i.st), false).await;
        let f = seat_facts_of(&i, "j1").await;
        assert_eq!(f["unidentified"], serde_json::json!([]), "{f}");
        assert_eq!(
            f["visitors"],
            serde_json::json!([{"name": "Ann", "groups": ["Family", "Hikes"], "since": first}]),
            "{f}"
        );
        assert_eq!(
            seat_facts_of(&i, "s1").await["visitors"],
            serde_json::json!([{"name": "Ann", "groups": ["Family"], "since": first}]),
            "Sam is in Family, not in Hikes"
        );
    }

    /// **Read at most every so often** (deploy's review of #1196, minor 2): the
    /// tick asks every 30 s, and the founder's groups are read again only
    /// after [`PEOPLE_AGAIN`], or at once when a visitor is made.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_founders_groups_are_read_at_most_every_so_often() {
        let (i, _) = family("people-again", false).await;
        for _ in 0..3 {
            note_people(Here::new(&i.home, &i.accounts, &i.st), false).await;
        }
        assert_eq!(people_reads(&i.home), 1, "once in the window");
        note_people(Here::new(&i.home, &i.accounts, &i.st), true).await;
        assert_eq!(people_reads(&i.home), 2, "a visitor made: read at once");
    }

    /// **Who of the village is in a group is by key** (deploy's review of
    /// #1197, 2): Sam's key counts; his address with no key, or a key that
    /// isn't his, doesn't; Yuki's agent j1 isn't Yuki. A pin of `people_in`.
    #[tokio::test(flavor = "multi_thread")]
    async fn who_is_in_a_group_is_by_key() {
        let (i, _) = family("people-by-key", false).await;
        let sam = crate::rooms::own_key(i.person("sam")).await.unwrap();
        let j1 = i.agent("j1").1;
        let j1_key = crate::rooms::own_key(&j1).await.unwrap();
        let addr = crate::hermetic::address("sam");
        let member = |key: Option<String>| crate::rooms::Member {
            id: crate::dc::ContactId::new(42),
            addr: addr.clone(),
            key,
        };
        let sams = people_in(&[member(Some(sam))], &i.st.registry);
        assert_eq!(
            sams.into_iter().collect::<Vec<_>>(),
            [HumanId("sam".into())]
        );
        for (what, key) in [
            ("an address alone", None),
            ("a key that isn't his", Some("ABCDEF".to_string())),
            ("Yuki's agent", Some(j1_key)),
        ] {
            assert!(
                people_in(&[member(key)], &i.st.registry).is_empty(),
                "{what}"
            );
        }
    }

    /// **A resident who leaves stops seeing the group's visits** (deploy's
    /// review of #1197, 2): on the next reading. A pin.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_resident_who_leaves_stops_seeing_the_groups_visits() {
        let (mut i, grpid) = family("people-leaves", false).await;
        made(&mut i, &grpid, "Family").await;
        note_people(Here::new(&i.home, &i.accounts, &i.st), true).await;
        assert_eq!(seat_facts_of(&i, "s1").await["visitors"][0]["name"], "Ann");
        let fam = copy_of(i.person("yuki"), "Family").await;
        let sam = contact_on(i.person("yuki"), "sam").await;
        deltachat::chat::remove_contact_from_chat(i.person("yuki"), fam, sam)
            .await
            .unwrap();
        i.deliver().await;
        note_people(Here::new(&i.home, &i.accounts, &i.st), true).await;
        assert_eq!(
            seat_facts_of(&i, "s1").await["visitors"],
            serde_json::json!([]),
            "Sam left Family"
        );
    }

    /// **Told of someone, the founder finds them on the People tab** (deploy's
    /// review of #1197, 1): telling him reads his groups again at once, not
    /// up to [`PEOPLE_AGAIN`] and a tick later.
    #[tokio::test(flavor = "multi_thread")]
    async fn someone_the_founder_is_told_of_is_on_his_people_tab_at_once() {
        let mut i = Install::new("people-told", &[("yuki", &["j1"])]).await;
        i.add_stranger("ann").await;
        i.add_stranger("bob").await;
        let fam = i.group("yuki", "Family", &["j1", "ann"]).await;
        i.says("yuki", fam, "one").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        note_people(Here::new(&i.home, &i.accounts, &i.st), false).await;
        assert_eq!(unidentified_facts(&i.home).len(), 1, "Ann");
        let bob = contact_on(i.person("yuki"), "bob").await;
        deltachat::chat::add_contact_to_chat(i.person("yuki"), fam, bob)
            .await
            .unwrap();
        i.deliver().await;
        i.says("yuki", fam, "two").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(
            unidentified_facts(&i.home).len(),
            2,
            "Bob too: {:?}",
            unidentified_facts(&i.home)
        );
    }

    /// **A tap for a group none of the founder's agents is in** (#1173's
    /// M10) is answered why.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_tap_for_a_group_without_a_founders_agent_is_answered_why() {
        let (i, _) = family("visit-no-agent", false).await;
        let trip = i.group("sam", "Trip", &["s1", "yuki", "ann"]).await;
        i.says("sam", trip, "a trip?").await;
        i.deliver().await;
        let trip_id = crate::dc::chat(i.person("sam"), trip).await.unwrap().grpid;
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let yukis = seat_card(&i, "yuki");
        on_seat(&i, yukis.0, yukis.1, tap(&trip_id, &ann)).await;
        the_loop(&i).await;
        let a = last_answer(&i, yukis).await;
        assert_eq!(a["ok"], false, "{a}");
        assert!(
            a["said"]
                .as_str()
                .unwrap()
                .starts_with("none of your agents is in that group"),
            "{a}"
        );
    }

    /// **Already a visitor, end to end** (#1173's M10): a second tap is
    /// answered so.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_tap_for_a_visitor_is_answered_already_one() {
        let (mut i, grpid) = family("visit-twice", false).await;
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let yukis = seat_card(&i, "yuki");
        on_seat(&i, yukis.0, yukis.1, tap(&grpid, &ann)).await;
        i.st = (*the_loop(&i).await).clone();
        past(vilago_core::now()).await;
        on_seat(&i, yukis.0, yukis.1, tap(&grpid, &ann)).await;
        let st = the_loop(&i).await;
        assert_eq!(st.registry.visitors.len(), 1);
        let a = last_answer(&i, yukis).await;
        assert_eq!(
            (a["ok"].clone(), a["said"].clone()),
            (
                serde_json::json!(false),
                serde_json::json!("they're already a visitor there")
            ),
            "{a}"
        );
    }

    /// **A record that can't be saved is undone** (#1173's M10), and the card
    /// is told.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitor_that_cant_be_saved_is_undone() {
        let (i, grpid) = family("visit-unsaved", false).await;
        let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let yukis = seat_card(&i, "yuki");
        on_seat(&i, yukis.0, yukis.1, tap(&grpid, &ann)).await;
        let state = crate::state::state_path(&i.home);
        std::fs::remove_file(&state).unwrap();
        std::fs::create_dir(&state).unwrap();
        let st = the_loop(&i).await;
        assert!(st.registry.visitors.is_empty(), "kept unsaved");
        let a = last_answer(&i, yukis).await;
        assert_eq!(a["ok"], false, "{a}");
        assert!(
            a["said"]
                .as_str()
                .unwrap()
                .starts_with("they couldn't be recorded"),
            "{a}"
        );
    }

    /// **The founder's agent is read before his envoy** (deploy's review of
    /// #1184, 3): the order Make visitor reads them in.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_founders_agent_is_read_before_his_envoy() {
        let (mut i, _) = family_of(
            "visit-agent-envoy",
            &["e1", "j1"],
            &["e1", "j1", "sam", "ann"],
        )
        .await;
        i.st.registry.set_instance_kind(
            &vilago_core::InstanceKey::new("yuki", "e1"),
            vilago_core::AgentKind::Envoy,
        );
        lags(&i, "e1").await;
        assert_eq!(
            ticked(&i).await.registry.visitors.len(),
            1,
            "ended on e1's copy"
        );
    }

    /// **A change walks past a founder's agent that isn't in the group**
    /// (deploy's review of #1184, 3), to the next.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_change_walks_past_a_founders_agent_not_in_the_group() {
        let (i, _) = family_of("visit-walks-past", &["j2", "j1"], &["j1", "sam", "ann"]).await;
        let (inst, j1) = i.agent("j1");
        let chat = copy_of(&j1, "Family").await;
        let mut st = std::sync::Arc::new(i.st.clone());
        let typ = crate::dc::EventType::ChatModified(chat);
        on_event(&i.home, &i.accounts, &mut st, inst.account, &typ).await;
        assert_eq!(st.registry.visitors.len(), 1, "ended at j2");
        let (_, j2) = i.agent("j2");
        assert_eq!((listed(&j2), listed(&j1)), (1, 1));
    }

    /// **A visit ends when the founder leaves the group** (Yuki, 2026-10-22:
    /// "Yes, it ends"): he must be in it for as long as it lasts.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_founder_leaving_ends_the_visits_he_made() {
        let (mut i, grpid) = family("visit-founder-leaves", false).await;
        made(&mut i, &grpid, "Family").await;
        let yukis_copy = copy_of(i.person("yuki"), "Family").await;
        i.leaves("yuki", yukis_copy).await;
        i.deliver().await;
        assert!(ticked(&i).await.registry.visitors.is_empty(), "kept");
    }

    /// **A late copy of an add from before the visit ends it** -- the cost of
    /// dating an add by when it was received (deploy's review of #1178,
    /// finding 2): the founder makes them a visitor again. Dated by the
    /// sender's clock instead, any member's client could backdate a re-add.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_copy_of_an_earlier_add_ends_the_visit() {
        let (mut i, grpid) = family("visit-late-add", false).await;
        let yuki = i.person("yuki");
        let fam = copy_of(yuki, "Family").await;
        let ann = contact_on(yuki, "ann").await;
        deltachat::chat::remove_contact_from_chat(yuki, fam, ann)
            .await
            .unwrap();
        past(vilago_core::now()).await;
        deltachat::chat::add_contact_to_chat(yuki, fam, ann)
            .await
            .unwrap();
        // Made a visitor after the add was sent, before j1 has it.
        past(vilago_core::now()).await;
        let key = made(&mut i, &grpid, "Family").await;
        past(vilago_core::now()).await;
        i.deliver().await;
        let st = ticked(&i).await;
        assert!(st.registry.visitor_of(Some(&key), &grpid).is_none(), "kept");
    }

    /// **A re-add with a backdated Date still ends the visit** (deploy's
    /// review of #1178, finding 2): Yuki removes Ann and she is added back, the
    /// line's sent time forged to before she was made a visitor -- as a
    /// member's own client can write it. dc-core stores what the Date said.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_backdated_re_add_still_ends_the_visit() {
        let (mut i, grpid) = family("visit-backdated", false).await;
        let key = made(&mut i, &grpid, "Family").await;
        let made_at = i.st.registry.visitors[0].made_at as i64;
        past(made_at as u64).await;
        let yuki = i.person("yuki");
        let fam = copy_of(yuki, "Family").await;
        let ann = contact_on(yuki, "ann").await;
        deltachat::chat::remove_contact_from_chat(yuki, fam, ann)
            .await
            .unwrap();
        past(vilago_core::now()).await;
        deltachat::chat::add_contact_to_chat(yuki, fam, ann)
            .await
            .unwrap();
        i.deliver().await;
        // On j1's copy, every line since the visit dated as if sent before it.
        let (_, j1) = i.agent("j1");
        let on_j1 = crate::rooms::find_by_grpid(&j1, &grpid)
            .await
            .unwrap()
            .unwrap();
        j1.sql()
            .execute(
                "UPDATE msgs SET timestamp_sent=?, timestamp=? WHERE chat_id=? AND timestamp_sent>?",
                (made_at - 100, made_at - 100, on_j1, made_at - 1),
            )
            .await
            .unwrap();
        let st = ticked(&i).await;
        assert!(
            st.registry.visitor_of(Some(&key), &grpid).is_none(),
            "kept by a forged date"
        );
    }

    /// **A visit its group's event ends refreshes the group's card** (#971
    /// 7b; deploy, 2026-10-24): her removal is handed to `on_event` as the
    /// serve loop hands it, and no tick runs, so the card stops naming her as
    /// a visitor there.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visit_its_groups_event_ends_refreshes_the_groups_card() {
        let (mut i, grpid) = family("visit-event-card", false).await;
        let key = made(&mut i, &grpid, "Family").await;
        let conv = vilago_core::ConvId(grpid.clone());
        crate::board::refresh_board(&i.home, &i.accounts, &i.st, &conv, &[])
            .await
            .unwrap();
        i.deliver().await;
        let (msg, _) = card_in(&i, "sam").await;
        let mid = deltachat::message::Message::load_from_db(i.person("sam"), msg)
            .await
            .unwrap()
            .rfc724_mid()
            .to_string();
        let named = vec![vilago_board::self_addr(&key, &mid)];
        assert_eq!(
            visitor_ids_become(&i, "sam", msg, &named).await,
            Some(named),
            "not named once made"
        );
        let (inst, j1) = i.agent("j1");
        let events = j1.get_event_emitter();
        let yuki = i.person("yuki");
        let fam = copy_of(yuki, "Family").await;
        deltachat::chat::remove_contact_from_chat(yuki, fam, contact_on(yuki, "ann").await)
            .await
            .unwrap();
        i.deliver().await;
        let mut st = std::sync::Arc::new(i.st.clone());
        while let Ok(Some(ev)) =
            tokio::time::timeout(std::time::Duration::from_millis(300), events.recv()).await
        {
            if ev.id == inst.account {
                on_event(&i.home, &i.accounts, &mut st, ev.id, &ev.typ).await;
            }
        }
        assert!(
            st.registry.visitor_of(Some(&key), &grpid).is_none(),
            "the premise: her visit ended"
        );
        assert_eq!(
            visitor_ids_become(&i, "sam", msg, &[]).await,
            Some(Vec::new()),
            "still named once her visit ended"
        );
    }

    /// **Her removal, as j1's account reports it, ends her visit before any
    /// tick** (deploy's review of #1178, finding 1): the events dc-core emits
    /// are handed to `on_event` as the serve loop hands them.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_event_of_her_removal_ends_her_visit_before_the_tick() {
        let (mut i, grpid) = family("visit-event", false).await;
        let key = made(&mut i, &grpid, "Family").await;
        let (inst, j1) = i.agent("j1");
        let events = j1.get_event_emitter();
        let yuki = i.person("yuki");
        let fam = copy_of(yuki, "Family").await;
        deltachat::chat::remove_contact_from_chat(yuki, fam, contact_on(yuki, "ann").await)
            .await
            .unwrap();
        i.deliver().await;
        let mut st = std::sync::Arc::new(i.st.clone());
        let mut handed = 0;
        while let Ok(Some(ev)) =
            tokio::time::timeout(std::time::Duration::from_millis(300), events.recv()).await
        {
            if ev.id == inst.account {
                handed += 1;
                on_event(&i.home, &i.accounts, &mut st, ev.id, &ev.typ).await;
            }
        }
        assert!(handed > 0, "j1's account said nothing");
        assert!(st.registry.visitor_of(Some(&key), &grpid).is_none(), "kept");
        let saved = crate::state::load_state(&i.home).unwrap();
        assert!(saved.registry.visitors.is_empty(), "not saved");
    }

    /// **Only a change to a group with visitors is read, once in a while**
    /// (deploy's review of #1178, finding 1): `ChatModified` comes with every
    /// send (#360). Another group's change, or another kind of event, reads
    /// nothing; the same group's change again at once is left to the tick.
    #[tokio::test(flavor = "multi_thread")]
    async fn only_a_change_to_a_group_with_visitors_is_read_and_not_twice_at_once() {
        use crate::dc::EventType;
        let (mut i, grpid) = family("visit-scope", false).await;
        // Long enough that a loaded gate can't let it pass mid-test
        // (deploy's review of #1181, 1).
        look_again_for_test(&i.home, std::time::Duration::from_secs(600));
        made(&mut i, &grpid, "Family").await;
        let hikes = i.group("yuki", "Hikes", &["j1", "sam"]).await;
        i.says("yuki", hikes, "a walk?").await;
        i.deliver().await;
        let (inst, j1) = i.agent("j1");
        let (on_hikes, on_family) = (copy_of(&j1, "Hikes").await, copy_of(&j1, "Family").await);
        let mut st = std::sync::Arc::new(i.st.clone());
        let a = inst.account;
        for typ in [
            EventType::ChatModified(on_hikes),
            EventType::MsgsChanged {
                chat_id: on_family,
                msg_id: crate::dc::MsgId::new(5),
            },
        ] {
            on_event(&i.home, &i.accounts, &mut st, a, &typ).await;
        }
        assert_eq!(reads(&i.home), 0, "read for nobody's visit");
        on_event(
            &i.home,
            &i.accounts,
            &mut st,
            a,
            &EventType::ChatModified(on_family),
        )
        .await;
        assert_eq!(reads(&i.home), 1, "Family's change unread");
        // Removed now, and changed again at once: left to the tick.
        let yuki = i.person("yuki");
        let fam = copy_of(yuki, "Family").await;
        deltachat::chat::remove_contact_from_chat(yuki, fam, contact_on(yuki, "ann").await)
            .await
            .unwrap();
        i.deliver().await;
        on_event(
            &i.home,
            &i.accounts,
            &mut st,
            a,
            &EventType::ChatModified(on_family),
        )
        .await;
        assert_eq!(reads(&i.home), 1, "read twice at once");
        assert_eq!(st.registry.visitors.len(), 1);
        assert!(
            ticked(&i).await.registry.visitors.is_empty(),
            "the tick missed it"
        );
    }

    /// **The serve loop hands each event to `on_event`**, with the account it
    /// came on: the one place a chat's change is looked at. The loop hands
    /// each event to `dispatch::on_event` (#1696), which hands it on here.
    #[test]
    fn the_serve_loop_hands_its_events_to_on_event() {
        let (serve, dispatch) = (include_str!("serve.rs"), include_str!("dispatch.rs"));
        assert!(
            serve.contains("crate::dispatch::on_event("),
            "the serve loop no longer hands its events to dispatch"
        );
        assert!(
            dispatch.contains("crate::visiting::on_event(home, accts, st, ev.id, &ev.typ).await;"),
            "the serve loop no longer hands its events to on_event"
        );
        assert!(
            !serve.contains("may_end_a_visit") && !dispatch.contains("may_end_a_visit"),
            "a second way in"
        );
    }
}
