//! **An envoy's Job, shown wherever it speaks** (#971 transparency, Yuki
//! 2026-10-20: "envoys can't be spies", and the people it talks with must
//! understand what it is).
//!
//! An envoy follows only its Job, which its person sets and which is public.
//! So before it says anything in a group, that group is shown its current
//! Job, with [`promise`]: what an envoy is, in the same words the Board uses.
//!
//! - **The guarantee:** [`show_if_due`] runs inside `floor::may_speak`, after
//!   the silence check, so no send of an envoy's into a group goes out before
//!   its current Job has. A Job that can't be shown stops the send
//!   ([`NotShown`]). One shown but not recorded is kept for this run, so it
//!   isn't shown again at every send.
//! - **On time:** `renewal::on_message` shows it when the envoy first sees a
//!   group (the member-added line, or the first message), and [`on_tick`]
//!   shows a changed Job in each of its groups.
//! - **Once:** the sha of what each group was shown is kept in
//!   `envoy-shown.json`, and compared under a lock per account and chat.
//! - **On its Board:** a group shown a Job has its card refreshed on the next
//!   tick, which makes one if it has none.

use crate::dc::ChatId;
use crate::dc::Chattype;
use crate::dc::Context;
use crate::state::instance_dir;
use anyhow::Result;
use std::collections::BTreeMap;
use std::path::Path;
use vilago_core::ConvId;
use vilago_core::{Actor, EventKind, Timeline};
use vilago_home::here::Here;

/// **What an envoy is, in plain words** (#971 transparency, Yuki 2026-10-20):
/// the one text its announcement and a group's Board both show.
pub(crate) fn promise(registry: &vilago_core::Humans, inst: &vilago_core::Instance) -> String {
    let person = crate::reviews::owner_of(registry, &inst.human);
    format!(
        "{name} is {person}'s envoy. It follows only its Job, which {person} sets and \
         everyone here can read. Nothing from its private chats reaches this group, but \
         {person} can ask it about this one. It can't run commands, use a browser, or open \
         {person}'s mail, files or calendar. Its notes for this group are in the Vilago app.",
        name = registry.shown(&inst.agent),
    )
}

/// **What a group is shown, and the sha of the Job in it**: the promise,
/// then the Job's title and details as stored. `changed` opens it with the
/// news, for a group shown an earlier Job. An unreadable definition is an
/// error: a Job that can't be read can't be shown, so the envoy says nothing.
pub(crate) fn announcement(
    home: &Path,
    registry: &vilago_core::Humans,
    inst: &vilago_core::Instance,
    changed: bool,
) -> Result<(String, String)> {
    let d = vilago_core::Definition::load(&instance_dir(home, &inst.key()))?;
    let sha =
        crate::agentcard::job_sha(d.role.as_deref(), d.persona.as_deref()).unwrap_or_default();
    let title = d.role.as_deref().map(str::trim).filter(|t| !t.is_empty());
    let job = match (title, d.persona_text()) {
        (None, None) => "It has no Job yet, so it follows only vilago's own rules.".to_string(),
        (t, details) => format!(
            "Its Job: {}{}",
            t.unwrap_or("(no title)"),
            details.map(|d| format!("\n{d}")).unwrap_or_default()
        ),
    };
    let news = if changed {
        format!("{}'s Job changed.\n\n", registry.shown(&inst.agent))
    } else {
        String::new()
    };
    Ok((format!("{news}{}\n\n{job}", promise(registry, inst)), sha))
}

/// **Why an envoy's send was stopped**: its Job isn't shown in this group,
/// and couldn't be. Typed, so it is told apart from a failed send.
#[derive(Debug)]
pub(crate) struct NotShown {
    pub(crate) why: String,
}

impl std::fmt::Display for NotShown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "an envoy's Job isn't shown in this group, so it says nothing there: {}",
            self.why
        )
    }
}

impl std::error::Error for NotShown {}

fn not_shown(e: anyhow::Error) -> anyhow::Error {
    anyhow::Error::new(NotShown {
        why: format!("{e:#}"),
    })
}

/// **What each group was shown**: by agent key, then grpid, the sha of the
/// Job it was shown.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Shown {
    pub(crate) by_agent: BTreeMap<String, BTreeMap<String, String>>,
    /// **The joining each was shown for**, by agent key, then grpid: the id
    /// of the newest line on the envoy's copy saying it was added, or 0
    /// ([`joined_at`]). Absent from a file written before.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) joins: BTreeMap<String, BTreeMap<String, u32>>,
}

/// **This module's state, the install's** (#1669, step 4 of #1661): what were statics keyed
/// by home, each read through its install now, its key as before.
#[derive(Default)]
#[allow(clippy::type_complexity)]
struct EnvoyJobState {
    /// [`joined_at`]'s, by the account's database file and chat.
    joined: std::sync::Mutex<BTreeMap<(std::path::PathBuf, u32), (u32, u32)>>,
    /// [`shown_here`].
    shown_here: ShownHere,
    /// [`boards_due`].
    boards_due: BoardsDue,
    /// [`locks`].
    locks: vilago_core::held::KeyedLocks<(u32, u32)>,
    /// [`swept`].
    swept: std::sync::Mutex<BTreeMap<(std::path::PathBuf, String), String>>,
    /// [`steady`].
    steady: Steady,
    /// [`asked_locks`].
    asked_locks: vilago_core::held::KeyedLocks<(u32, u32)>,
}

/// `home`'s [`EnvoyJobState`].
fn state(home: &std::path::Path) -> &'static EnvoyJobState {
    vilago_core::install::Install::of(home).get::<EnvoyJobState>()
}

/// **The newest line on `ctx`'s copy of `chat` saying it was added**, by
/// message id, or 0 for none (deploy's review of #1143, the forget_shown
/// gap): an announcement is for one joining. `None` when the chat can't be
/// read. Each line is read once, by the account's database file.
async fn joined_at(home: &Path, ctx: &Context, chat: ChatId) -> Option<u32> {
    let index = &state(home).joined;
    let slot = (ctx.get_dbfile().to_path_buf(), chat.to_u32());
    let (read_to, latest) = index
        .lock()
        .ok()
        .and_then(|i| i.get(&slot).copied())
        .unwrap_or_default();
    let items = crate::dc::chat_items(ctx, chat).await.ok()?;
    let mut lines = Vec::new();
    for item in items {
        let crate::dc::ChatItem::Message { msg_id } = item else {
            continue;
        };
        let id = msg_id.to_u32();
        if id <= read_to {
            continue;
        }
        let added = match crate::dc::Message::load_from_db(ctx, msg_id).await {
            Ok(m) if m.get_info_type() == crate::dc::SystemMessage::MemberAddedToGroup => {
                matches!(m.get_info_contact_id(ctx).await, Ok(Some(c)) if c == crate::dc::ContactId::SELF)
            }
            _ => false,
        };
        lines.push((id, added));
    }
    let (read_to, latest) = joins_read((read_to, latest), &lines);
    if let Ok(mut i) = index.lock() {
        i.insert(slot, (read_to, latest));
    }
    Some(latest)
}

/// `(read_to, latest)` after a pass over `lines`, each `(id, added)` in the
/// chat's order: the highest id read, and the highest line saying the envoy
/// itself was added.
///
/// **Ids don't rise in the chat's order** (deploy's review of #1190):
/// dc-core sorts by each message's sort timestamp, which its sender's clock
/// sets, then by id. New lines always get higher ids, so a pass skips only
/// the ids at or below where it started, and keeps the highest of each,
/// whatever the order. A whole read and a run of passes give one answer.
fn joins_read((read_to, latest): (u32, u32), lines: &[(u32, bool)]) -> (u32, u32) {
    let from = read_to;
    lines.iter().filter(|(id, _)| *id > from).fold(
        (read_to, latest),
        |(read_to, latest), &(id, added)| {
            (read_to.max(id), if added { latest.max(id) } else { latest })
        },
    )
}

pub(crate) fn shown(home: &Path) -> vilago_core::json::Store<Shown> {
    vilago_core::json::Store::new(home.join("envoy-shown.json"))
}

/// **What this process has shown**, by home, agent key and grpid: the sha.
/// Read before the store, so a record that failed doesn't show a Job again.
type ShownHere = std::sync::Mutex<BTreeMap<(std::path::PathBuf, String, String), String>>;
fn shown_here(home: &Path) -> &'static ShownHere {
    &state(home).shown_here
}

/// **Groups whose card is to show a Job just shown**, by home: refreshed on
/// the next tick.
type BoardsDue = std::sync::Mutex<std::collections::BTreeSet<(std::path::PathBuf, ConvId)>>;
fn boards_due(home: &Path) -> &'static BoardsDue {
    &state(home).boards_due
}

/// **That `key`'s Job was shown in `conv`, forgotten**, here and in the store:
/// it isn't in that group any more.
fn forget_shown(home: &Path, key: &str, conv: &ConvId) {
    shown_here(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(home.to_path_buf(), key.to_string(), conv.0.clone()));
    if let Err(e) = shown(home).update(|s| {
        if let Some(m) = s.by_agent.get_mut(key) {
            m.remove(&conv.0);
        }
        if let Some(m) = s.joins.get_mut(key) {
            m.remove(&conv.0);
        }
    }) {
        eprintln!(
            "vilago: {key} left {}, still recorded as shown its Job: {e:#}",
            conv.0
        );
    }
}

/// **As if [`JOB_STEADY`] had passed** for each Job a test's tick has seen.
#[cfg(test)]
pub(crate) fn as_if_steady(home: &Path) {
    for ((h, _), (_, since)) in steady(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter_mut()
    {
        if h == home {
            *since = None;
        }
    }
}

/// **This process forgets what it showed, as a restart does** (deploy's
/// review of #1143, I2): the store is what remains.
#[cfg(test)]
pub(crate) fn as_if_restarted(home: &Path) {
    shown_here(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(h, _, _), _| h != home);
    boards_due(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(h, _)| h != home);
    steady(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(h, _), _| h != home);
    swept(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(h, _), _| h != home);
}

/// One lock per account and chat: two sends at once show the Job once.
fn locks(home: &Path) -> &'static vilago_core::held::KeyedLocks<(u32, u32)> {
    &state(home).locks
}

/// **Show the envoy that `ctx` is its Job in `chat`, if that group hasn't
/// been shown it** (#971 transparency). Nothing for any other account, or
/// for a chat that isn't a group. Called by `floor::may_speak` once the chat
/// may be spoken in, so it never checks silence itself; the send it makes
/// is the one send that passes the gate without it.
pub(crate) async fn show_if_due(
    home: &Path,
    registry: &vilago_core::Humans,
    ctx: &Context,
    chat: ChatId,
) -> Result<()> {
    let Some(inst) = registry
        .instances
        .iter()
        .find(|i| i.account == ctx.get_id())
    else {
        return Ok(());
    };
    let key = inst.key();
    if !registry.is_envoy(&key) {
        return Ok(());
    }
    let c = crate::dc::chat(ctx, chat).await.map_err(not_shown)?;
    if c.get_type() != Chattype::Group {
        return Ok(());
    }
    let Some(conv) = ConvId::from_grpid(&c.grpid) else {
        return Ok(());
    };
    let _held = locks(home).lock((ctx.get_id(), chat.to_u32())).await;
    // **Out of the group, it forgets it was shown there** (deploy's review
    // of #1143, 7a): taken out and added back, it announces its Job again,
    // as on any joining. It can't say anything there meanwhile.
    if !c.is_self_in_chat(ctx).await.unwrap_or(false) {
        forget_shown(home, &key.to_string(), &conv);
        return Ok(());
    }
    // **Joined again since it was shown** (deploy's review of #1143, the
    // forget_shown gap): an announcement is for one joining, and a later one
    // -- removed and added back before anything saw it out, or while the
    // harness was down -- announces again. A record from before joins were
    // kept takes the one it finds, and announces nothing for it.
    let joined = joined_at(home, ctx, chat).await;
    let store = shown(home);
    if let Some(joined) = joined {
        let k = key.to_string();
        let held = store.load();
        match held.joins.get(&k).and_then(|m| m.get(&conv.0)).copied() {
            Some(j) if j != joined => forget_shown(home, &k, &conv),
            None if held
                .by_agent
                .get(&k)
                .is_some_and(|m| m.contains_key(&conv.0)) =>
            {
                if let Err(e) = store.update(|s| {
                    s.joins
                        .entry(k.clone())
                        .or_default()
                        .insert(conv.0.clone(), joined);
                }) {
                    eprintln!("vilago: {k}'s joining of {} isn't recorded: {e:#}", conv.0);
                }
            }
            _ => {}
        }
    }
    let here = (home.to_path_buf(), key.to_string(), conv.0.clone());
    // What this process showed first, then what the store holds.
    let was = shown_here(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&here)
        .cloned()
        .or_else(|| {
            store
                .load()
                .by_agent
                .get(&key.to_string())
                .and_then(|m| m.get(&conv.0))
                .cloned()
        });
    let (text, sha) = announcement(home, registry, inst, was.is_some()).map_err(not_shown)?;
    if was.as_deref() == Some(sha.as_str()) {
        return Ok(());
    }
    crate::dc::send_text_ungated(ctx, chat, text)
        .await
        .map_err(not_shown)?;
    // **Shown is shown** (the final review's I1): kept here first, so a
    // store that can't be written doesn't show it again at every send and
    // tick. At worst it is shown once more after a restart.
    shown_here(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(here, sha.clone());
    // **And its group's card shows it** (the final review's I2): on the next
    // tick, which makes the card if the group has none.
    boards_due(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((home.to_path_buf(), conv.clone()));
    if let Err(e) = store.update(|s| {
        s.by_agent
            .entry(key.to_string())
            .or_default()
            .insert(conv.0.clone(), sha.clone());
        if let Some(joined) = joined {
            s.joins
                .entry(key.to_string())
                .or_default()
                .insert(conv.0.clone(), joined);
        }
    }) {
        eprintln!(
            "vilago: {key} showed its Job in {}, but it isn't recorded: {e:#}",
            conv.0
        );
    }
    if let Ok(tl) = Timeline::open(home, &conv) {
        if let Err(e) = tl.append(
            Actor::Harness,
            None,
            EventKind::Decision {
                what: format!("{key} showed its Job here"),
                reason: "an envoy's Job is shown in a group before it speaks there, and again \
                         when it changes (#971)"
                    .into(),
            },
        ) {
            eprintln!(
                "vilago: {key} showed its Job in {}, unrecorded: {e:#}",
                conv.0
            );
        }
    }
    Ok(())
}

/// **Every group on `ctx`'s account that its person is in**, with its
/// conversation: where an envoy may be heard.
async fn its_groups(
    ctx: &Context,
    registry: &vilago_core::Humans,
    human: &vilago_core::HumanId,
) -> Vec<(ChatId, ConvId)> {
    let mut out = Vec::new();
    let Ok(list) = crate::dc::Chatlist::try_load(ctx, 0, None, None).await else {
        return out;
    };
    for n in 0..list.len() {
        let Ok(id) = list.get_chat_id(n) else {
            continue;
        };
        let Ok(c) = crate::dc::chat(ctx, id).await else {
            continue;
        };
        if c.get_type() != Chattype::Group {
            continue;
        }
        let Some(conv) = ConvId::from_grpid(&c.grpid) else {
            continue;
        };
        // **Only where it can send** (the final review's I3): a group it was
        // taken out of stays on its account, and a send there never works.
        if !c.can_send(ctx).await.unwrap_or(false) {
            continue;
        }
        if crate::onboarding::its_human_is_here(ctx, id, registry, human).await == Some(true) {
            out.push((id, conv));
        }
    }
    out
}

/// The sha each envoy's groups were last brought up to, in this process, by
/// home and key: a tick does nothing for a Job it has already shown.
fn swept(home: &Path) -> &'static std::sync::Mutex<BTreeMap<(std::path::PathBuf, String), String>> {
    &state(home).swept
}

/// **How long a changed Job stays put before the tick shows it** (deploy's
/// review of #1143, Minor 4): each Board save is a new Job, and three quick
/// saves would be three full posts in every group. A send shows it at once.
const JOB_STEADY: std::time::Duration = std::time::Duration::from_secs(180);

/// Each envoy's Job as the tick last saw it, by home and key, and since
/// when: `None` for the first a process sees, which counts as put, so a
/// boot still brings every group up to date.
type Steady =
    std::sync::Mutex<BTreeMap<(std::path::PathBuf, String), (String, Option<std::time::Instant>)>>;
fn steady(home: &Path) -> &'static Steady {
    &state(home).steady
}

/// **Whether `key`'s Job, `sha`, has stayed put for [`JOB_STEADY`]**, or is
/// the first this process has seen. A new one starts the wait again.
fn steady_now(home: &Path, key: &str, sha: &str) -> bool {
    let mut s = steady(home).lock().unwrap_or_else(|e| e.into_inner());
    let at = (home.to_path_buf(), key.to_string());
    match s.get(&at) {
        None => {
            s.insert(at, (sha.to_string(), None));
            true
        }
        Some((seen, _)) if seen != sha => {
            s.insert(at, (sha.to_string(), Some(std::time::Instant::now())));
            false
        }
        Some((_, since)) => since.is_none_or(|t| t.elapsed() >= JOB_STEADY),
    }
}

/// **A changed Job, shown in each of its envoy's groups** (#971
/// transparency), on the housekeeping tick: once per Job a process sees,
/// so the first tick after a boot brings every group up to date, and a
/// change once it has stayed put ([`JOB_STEADY`]). Through
/// `floor::may_speak`, so a silent group is left until it may speak; a group
/// that failed is tried again on the next tick. Each group's card is
/// refreshed, since it shows the Job.
pub(crate) async fn on_tick(at: Here<'_>) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    // The cards of groups shown a Job since the last tick.
    let due: Vec<ConvId> = {
        let mut d = boards_due(home).lock().unwrap_or_else(|e| e.into_inner());
        let mine: Vec<_> = d.iter().filter(|(h, _)| h == home).cloned().collect();
        for x in &mine {
            d.remove(x);
        }
        mine.into_iter().map(|(_, c)| c).collect()
    };
    for conv in due {
        if let Err(e) = crate::board::refresh_board(home, accounts, st, &conv, &[]).await {
            eprintln!(
                "vilago: {}'s card doesn't show its envoys yet: {e:#}",
                conv.0
            );
        }
    }
    for inst in st
        .registry
        .instances
        .iter()
        .filter(|i| st.registry.is_envoy(&i.key()))
    {
        let key = inst.key();
        let Ok((_, sha)) = announcement(home, &st.registry, inst, false) else {
            continue;
        };
        let at = (home.to_path_buf(), key.to_string());
        let done = swept(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&at)
            == Some(&sha);
        // Read on every tick, before `done`, so a Job saved back starts
        // the wait again too.
        let put = steady_now(home, &key.to_string(), &sha);
        if done || !put {
            continue;
        }
        let Some(ctx) = accounts.get(&inst.account) else {
            continue;
        };
        let mut all = true;
        for (chat, conv) in its_groups(ctx, &st.registry, &inst.human).await {
            // **No group is picked here** (#971 dedicated envoys; the final
            // review's I2): one with no group yet shows its Job in a group
            // with someone outside before its first word there, not on the
            // tick, so its group is where it first reads or speaks.
            if crate::envoy_group::not_yet_its(ctx, &st.registry, inst, chat).await {
                continue;
            }
            match crate::floor::may_speak(ctx, chat).await {
                Ok(()) => {}
                Err(e) if crate::floor::is_silent(&e) => {}
                Err(e) => {
                    all = false;
                    eprintln!("vilago: {key}'s Job isn't shown in {} yet: {e:#}", conv.0);
                }
            }
            if let Err(e) = crate::board::refresh_board(home, accounts, st, &conv, &[]).await {
                eprintln!(
                    "vilago: {}'s card doesn't show {key}'s Job yet: {e:#}",
                    conv.0
                );
            }
        }
        if all {
            swept(home)
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(at, sha);
        }
    }
}

/// **The envoys among a chat's `members`**, by the registry: a member's key,
/// and for this account's own place in it (`SELF`), its instance.
fn envoys_in<'a>(
    registry: &'a vilago_core::Humans,
    own_account: u32,
    members: &[crate::rooms::Member],
) -> Vec<&'a vilago_core::Instance> {
    let mut out: Vec<&vilago_core::Instance> = members
        .iter()
        .filter_map(|m| {
            if m.id == crate::dc::ContactId::SELF {
                registry.instances.iter().find(|i| i.account == own_account)
            } else {
                registry.instance_by_key(m.key.as_deref())
            }
        })
        .filter(|i| registry.is_envoy(&i.key()))
        .collect();
    out.sort_by(|a, b| (&a.human.0, &a.agent.0).cmp(&(&b.human.0, &b.agent.0)));
    out.dedup_by(|a, b| a.key() == b.key());
    out
}

/// **A group's envoys, as its card shows them** (#971 transparency): whose
/// each is, the promise, and its Job as stored. A Job that can't be read is
/// shown as none; that envoy says nothing there until it reads again
/// ([`show_if_due`]).
pub(crate) fn envoys_among(
    home: &Path,
    registry: &vilago_core::Humans,
    own_account: u32,
    members: &[crate::rooms::Member],
) -> Vec<vilago_board::Envoy> {
    envoys_in(registry, own_account, members)
        .into_iter()
        .map(|i| {
            let d =
                vilago_core::Definition::load(&instance_dir(home, &i.key())).unwrap_or_default();
            vilago_board::Envoy {
                agent: i.agent.0.clone(),
                name: registry.shown(&i.agent),
                whose: crate::reviews::owner_of(registry, &i.human),
                promise: promise(registry, i),
                title: d
                    .role
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_string),
                details: d.persona_text().map(str::to_string),
            }
        })
        .collect()
}

/// The most of one note a card is sent: 48 KB.
pub(crate) const NOTE_BYTES: usize = 48 * 1024;

/// **An envoy's notes for `conv`**: the `.md` files in its notes folder for
/// that chat (`envoy_places`), by name. Only plain files: a link is no note.
pub(crate) fn notes_of(
    home: &Path,
    key: &vilago_core::InstanceKey,
    conv: &ConvId,
) -> Vec<vilago_board::EnvoyNote> {
    let dir = crate::turn_spawned::envoy_places(home, key, conv).notes;
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out: Vec<vilago_board::EnvoyNote> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            if !name.ends_with(".md") {
                return None;
            }
            let meta = e.metadata().ok()?;
            let at = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            Some(vilago_board::EnvoyNote {
                name,
                at,
                bytes: meta.len(),
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// **One of an envoy's notes for `conv`, named as [`notes_of`] lists it**,
/// so nothing outside that folder can be named: its text, at most
/// [`NOTE_BYTES`], and whether it was cut there.
pub(crate) fn note_of(
    home: &Path,
    key: &vilago_core::InstanceKey,
    conv: &ConvId,
    name: &str,
) -> Option<(String, bool)> {
    notes_of(home, key, conv).iter().find(|n| n.name == name)?;
    let notes = crate::turn_spawned::envoy_places(home, key, conv).notes;
    let mut bytes = read_note(&notes, name)?;
    let shortened = bytes.len() > NOTE_BYTES;
    bytes.truncate(NOTE_BYTES);
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if shortened && text.ends_with('\u{FFFD}') {
        text.pop();
    }
    Some((text, shortened))
}

/// **A note's first [`NOTE_BYTES`] and one more, through its folder's
/// handle** (the link sweep's L4): a regular file, never through a link
/// swapped in after [`notes_of`] listed the name, and never waiting on a
/// FIFO planted there ([`vilago_core::atomic::Dir::open_read`]).
fn read_note(notes: &Path, name: &str) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    vilago_core::atomic::Dir::open_nofollow(notes)
        .ok()?
        .open_read(name)
        .ok()?
        .take(NOTE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

/// **At most this many answers a card an hour** (deploy's review of #1143,
/// Minor 1): dc-core keeps every post in a card's log and never prunes it,
/// and each copy of the card replays it when opened.
pub(crate) const ANSWERS_AN_HOUR: usize = 30;

/// **What each card was answered** (deploy's review of #1143, Minor 1), by
/// `{account}-{msg}`, for the cards current when it was last written.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Asked {
    #[serde(default)]
    cards: BTreeMap<String, Answered>,
}

/// One card's answers: what each carried, by `notes/<agent>` or
/// `note/<agent>/<name>` -- a list's names, dates and sizes, a note's date
/// and size -- and when the last hour's went out.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Answered {
    #[serde(default)]
    posted: BTreeMap<String, String>,
    #[serde(default)]
    recent: Vec<u64>,
}

fn asked(home: &Path) -> vilago_core::json::Store<Asked> {
    vilago_core::json::Store::new(home.join("envoy-asked.json"))
}

/// One lock per card: two batches at once answer once.
fn asked_locks(home: &Path) -> &'static vilago_core::held::KeyedLocks<(u32, u32)> {
    &state(home).asked_locks
}

/// **What a group's card asked about its envoys' notes, answered on it**
/// (#971 transparency): each ask in `raw`, at most four a batch, for an
/// envoy that is in this group, read from its notes for this group alone. An
/// ask on a one-to-one's card, or on a card since replaced, is answered
/// nothing.
pub(crate) async fn answer_asks(at: Here<'_>, account: u32, msg: u32, here: &ConvId, raw: &str) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let asks = vilago_board::envoy_asks_in(raw);
    let here = crate::board::card_conv(&st.registry, here);
    if asks.is_empty() || here.is_direct() || here.pair().is_some() {
        return;
    }
    let current = crate::board::cards(home)
        .load()
        .by_conv
        .get(&here.slug())
        .is_some_and(|c| c.msg == msg && c.account == account);
    let Some(ctx) = accounts.get(&account).filter(|_| current) else {
        return;
    };
    let Ok(Some(chat)) = crate::rooms::reach_conv(ctx, &st.registry, &here).await else {
        return;
    };
    let Some(members) = crate::rooms::members_of_chat(ctx, chat).await else {
        return;
    };
    let envoys = envoys_in(&st.registry, account, &members);
    // **Once each, and so many an hour** (deploy's review of #1143, Minor
    // 1): an answer the card's log holds already isn't posted again, and
    // past [`ANSWERS_AN_HOUR`] the rest wait.
    let _held = asked_locks(home).lock((account, msg)).await;
    let card = format!("{account}-{msg}");
    let now = vilago_core::now();
    let mut done = asked(home).load().cards.remove(&card).unwrap_or_default();
    done.recent.retain(|t| now.saturating_sub(*t) < 3600);
    let mut changed = false;
    for ask in asks.into_iter().take(4) {
        let (answer, carried, payload) = match ask {
            vilago_board::EnvoyAsk::Notes { agent } => {
                let Some(i) = envoys.iter().find(|i| i.agent.0 == agent) else {
                    continue;
                };
                let notes = notes_of(home, &i.key(), &here);
                let carried = serde_json::to_string(
                    &notes
                        .iter()
                        .map(|n| (&n.name, n.at, n.bytes))
                        .collect::<Vec<_>>(),
                )
                .unwrap_or_default();
                let answer = format!("notes/{agent}");
                if done.posted.get(&answer) == Some(&carried) {
                    continue;
                }
                (answer, carried, vilago_board::envoy_notes(&agent, &notes))
            }
            vilago_board::EnvoyAsk::Note { agent, name } => {
                let Some(i) = envoys.iter().find(|i| i.agent.0 == agent) else {
                    continue;
                };
                let Some((text, shortened)) = note_of(home, &i.key(), &here, &name) else {
                    continue;
                };
                // **By what it says** (#1192's review): by its time and size, a
                // same-second edit of the same size was taken as posted.
                let carried = {
                    use sha2::Digest as _;
                    format!("sha:{:x}", sha2::Sha256::digest(text.as_bytes()))
                };
                let answer = format!("note/{agent}/{name}");
                if done.posted.get(&answer) == Some(&carried) {
                    continue;
                }
                (
                    answer,
                    carried,
                    vilago_board::envoy_note(&agent, &name, &text, shortened),
                )
            }
        };
        if done.recent.len() >= ANSWERS_AN_HOUR {
            eprintln!(
                "vilago: the card in {} was answered {ANSWERS_AN_HOUR} times this hour; the rest wait",
                here.0
            );
            break;
        }
        match crate::cards::post(home, ctx, crate::dc::MsgId::new(msg), payload, None).await {
            Ok(_) => {
                done.posted.insert(answer, carried);
                done.recent.push(now);
                changed = true;
            }
            Err(e) => eprintln!(
                "vilago: an envoy's notes weren't sent to the card in {}: {e:#}",
                here.0
            ),
        }
    }
    if changed {
        let current: std::collections::BTreeSet<String> = crate::board::cards(home)
            .load()
            .by_conv
            .values()
            .map(|c| format!("{}-{}", c.account, c.msg))
            .collect();
        if let Err(e) = asked(home).update(|a| {
            a.cards.retain(|k, _| current.contains(k));
            a.cards.insert(card.clone(), done);
        }) {
            eprintln!(
                "vilago: what the card in {} was answered isn't recorded: {e:#}",
                here.0
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hermetic::Install;
    use crate::state::save_state;
    use vilago_core::InstanceKey;

    /// **A note is read through its folder's handle** (the link sweep's L4):
    /// a link at its name gives nothing, wherever it points, and a FIFO gives
    /// nothing without waiting.
    #[test]
    fn a_note_is_never_read_through_a_link_or_a_fifo() {
        let d = vilago_core::test_support::scratch("envoy-note-read");
        let notes = d.join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(notes.join("a.md"), "mine").unwrap();
        assert_eq!(read_note(&notes, "a.md").as_deref(), Some(&b"mine"[..]));
        let outside = d.join("outside.txt");
        std::fs::write(&outside, "not a note").unwrap();
        std::os::unix::fs::symlink(&outside, notes.join("b.md")).unwrap();
        assert_eq!(read_note(&notes, "b.md"), None);
        assert!(std::process::Command::new("mkfifo")
            .arg(notes.join("c.md"))
            .status()
            .unwrap()
            .success());
        let (tx, rx) = std::sync::mpsc::channel();
        let n = notes.clone();
        std::thread::spawn(move || {
            let _ = tx.send(read_note(&n, "c.md"));
        });
        let got = rx.recv_timeout(std::time::Duration::from_secs(10));
        assert_eq!(got.expect("not left waiting"), None);
    }

    fn e1() -> InstanceKey {
        InstanceKey::new("yuki", "e1")
    }

    /// **Ids don't rise in the chat's order** (deploy's review of #1190): a
    /// late message from a skewed clock sorts before an older line with a
    /// higher id. Any order, in one pass or two, gives the same joining.
    #[test]
    fn a_joining_is_read_whatever_the_order() {
        let late_first = [(25, false), (15, true)];
        assert_eq!(joins_read((0, 0), &late_first).1, 15, "one pass");
        let first = joins_read((0, 0), &[(15, true)]);
        assert_eq!(joins_read(first, &late_first).1, 15, "after a first pass");
        assert_eq!(
            joins_read((0, 0), &[(20, true), (15, true)]).1,
            20,
            "the newest"
        );
    }

    /// e1's Job, as its definition holds it.
    fn job(home: &Path, title: &str, details: &str) {
        let dir = instance_dir(home, &e1());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            vilago_core::Definition::path(&dir),
            format!("role = {title:?}\npersona = {details:?}\n"),
        )
        .unwrap();
    }

    /// Yuki's install with his agent j1 and his envoy e1, whose Job is
    /// "Trip planner".
    async fn yukis(tag: &str) -> Install {
        let mut i = Install::new(tag, &[("yuki", &["j1", "e1"])]).await;
        for inst in
            i.st.registry
                .instances
                .iter_mut()
                .filter(|x| x.key() == e1())
        {
            inst.kind = vilago_core::AgentKind::Envoy;
        }
        save_state(&i.home, &i.st).unwrap();
        job(&i.home, "Trip planner", "Plan the trip with everyone.");
        i
    }

    /// **`agent`'s copy of the group `person` made**: dc-core sends a new
    /// group with its first message, so `person` says one. Delivered, not
    /// walked, so nothing has answered or been shown.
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

    /// What Yuki's copy of `group` holds of e1's Job, once everything sent
    /// has arrived.
    async fn shown_to_yuki(i: &Install, group: ChatId) -> Vec<String> {
        i.deliver().await;
        i.texts("yuki", group)
            .await
            .into_iter()
            .filter(|t| t.contains("is Yuki's envoy"))
            .collect()
    }

    /// **The promise and the Job, in plain words** (Yuki, 2026-10-20), and
    /// the sha the Board's Job page uses.
    #[test]
    fn the_announcement_is_the_promise_then_the_job() {
        let home = vilago_core::test_support::scratch("envoy-job-text");
        let mut reg = vilago_core::Humans::default();
        let yuki = reg.add_human("yuki", "Yuki", "yuki@x");
        reg.add_instance(&yuki, "e1", 1, "e1@x");
        reg.set_instance_kind(&e1(), vilago_core::AgentKind::Envoy);
        let inst = reg.instances[0].clone();
        job(&home, "Trip planner", "Plan the trip with everyone.");
        let (text, sha) = announcement(&home, &reg, &inst, false).unwrap();
        assert!(
            text.starts_with(
                "Unu - e1 is Yuki's envoy. It follows only its Job, which Yuki sets and everyone here \
                 can read. Nothing from its private chats reaches this group, but Yuki can ask \
                 it about this one. It can't run commands, use a browser, or open Yuki's mail, files \
                 or calendar. Its notes for this group are in the Vilago app.\n\n"
            ),
            "{text}"
        );
        assert!(
            text.ends_with("Its Job: Trip planner\nPlan the trip with everyone."),
            "{text}"
        );
        assert_eq!(
            Some(sha),
            crate::agentcard::job_sha(Some("Trip planner"), Some("Plan the trip with everyone."))
        );
        let (changed, _) = announcement(&home, &reg, &inst, true).unwrap();
        assert!(
            changed.starts_with("Unu - e1's Job changed.\n\nUnu - e1 is Yuki's envoy."),
            "{changed}"
        );
        std::fs::remove_file(vilago_core::Definition::path(&instance_dir(&home, &e1()))).unwrap();
        let (none, _) = announcement(&home, &reg, &inst, false).unwrap();
        assert!(
            none.ends_with("It has no Job yet, so it follows only vilago's own rules."),
            "{none}"
        );
    }

    /// **Its Job goes out before anything it says in a group, and once**:
    /// e1 speaks twice where nothing has shown its Job, and Yuki's copy holds
    /// the Job first and once. j1 is no envoy, and shows nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_shows_its_job_before_it_first_speaks_in_a_group_and_once() {
        let i = yukis("envoy-shown-first").await;
        let group = i.group("yuki", "trip", &["j1", "e1"]).await;
        let mine = on_agent(&i, "yuki", group, "e1").await;
        let (_, e1) = i.agent("e1");
        crate::dc::send_text(&e1, mine, "hello from e1".into())
            .await
            .expect("e1 may speak");
        crate::dc::send_text(&e1, mine, "and again".into())
            .await
            .expect("e1 may speak");
        let (_, j1) = i.agent("j1");
        let grpid = crate::dc::chat(&e1, mine).await.unwrap().grpid;
        let theirs = crate::rooms::find_by_grpid(&j1, &grpid)
            .await
            .unwrap()
            .expect("j1 is in it");
        crate::dc::send_text(&j1, theirs, "hello from j1".into())
            .await
            .expect("j1 may speak");
        let shown = shown_to_yuki(&i, group).await;
        assert_eq!(shown.len(), 1, "{shown:?}");
        let texts = i.texts("yuki", group).await;
        let at = |s: &str| {
            texts
                .iter()
                .position(|t| t.contains(s))
                .unwrap_or_else(|| panic!("no {s:?} in {texts:?}"))
        };
        assert!(at("is Yuki's envoy") < at("hello from e1"), "{texts:?}");
        assert!(
            !texts.iter().any(|t| t.contains("j1 is Yuki's")),
            "{texts:?}"
        );
    }

    /// **It shows its Job when it arrives**: the walk of the first message
    /// in the group shows it, though nobody answers.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_shows_its_job_when_it_arrives_in_a_group() {
        let mut i = yukis("envoy-shown-arrives").await;
        i.answer_with(
            |_, _| -> std::sync::Arc<dyn vilago_core::Runtime + Send + Sync> {
                std::sync::Arc::new(crate::hermetic::Says::new(""))
            },
        );
        let group = i.group("yuki", "trip", &["j1", "e1"]).await;
        i.says("yuki", group, "welcome").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(shown_to_yuki(&i, group).await.len(), 1);
    }

    /// **A changed Job is shown again, on the tick, once**: the first tick
    /// shows the Job; a change is shown with the news once it has stayed put
    /// (deploy's review of #1143, Minor 4); a third tick shows nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_changed_job_is_shown_again_on_the_tick_once() {
        let i = yukis("envoy-shown-changed").await;
        let group = i.group("yuki", "trip", &["j1", "e1"]).await;
        on_agent(&i, "yuki", group, "e1").await;
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        job(
            &i.home,
            "Trip planner",
            "Plan the trip. Ask before booking.",
        );
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        assert_eq!(shown_to_yuki(&i, group).await.len(), 1, "not put yet");
        as_if_steady(&i.home);
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        let shown = shown_to_yuki(&i, group).await;
        assert_eq!(shown.len(), 2, "{shown:?}");
        assert!(
            shown[1].starts_with("Unu - e1's Job changed.")
                && shown[1].contains("Ask before booking."),
            "{shown:?}"
        );
    }

    /// **Quick saves are one post, of the last** (deploy's review of #1143,
    /// Minor 4): each save is a new Job, and the tick shows a change only
    /// once it has stayed put.
    #[tokio::test(flavor = "multi_thread")]
    async fn quick_saves_are_shown_once_the_job_stays_put() {
        let i = yukis("envoy-shown-steady").await;
        let group = i.group("yuki", "trip", &["j1", "e1"]).await;
        on_agent(&i, "yuki", group, "e1").await;
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        for details in [
            "Plan the trip.",
            "Plan the trip. Ask first.",
            "Plan the trip. Ask before booking.",
        ] {
            job(&i.home, "Trip planner", details);
            on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        }
        assert_eq!(
            shown_to_yuki(&i, group).await.len(),
            1,
            "shown as it changed"
        );
        as_if_steady(&i.home);
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        let shown = shown_to_yuki(&i, group).await;
        assert_eq!(shown.len(), 2, "{shown:?}");
        assert!(shown[1].contains("Ask before booking."), "{shown:?}");
    }

    /// **A Job saved back within the wait posts nothing** (deploy, on Minor
    /// 4), and the same change made again afterwards waits afresh.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_saved_back_within_the_wait_posts_nothing() {
        let i = yukis("envoy-shown-back").await;
        let group = i.group("yuki", "trip", &["j1", "e1"]).await;
        on_agent(&i, "yuki", group, "e1").await;
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        job(&i.home, "Trip planner", "Plan the trip. Ask first.");
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        job(&i.home, "Trip planner", "Plan the trip with everyone.");
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        as_if_steady(&i.home);
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        assert_eq!(shown_to_yuki(&i, group).await.len(), 1, "saved back");
        job(&i.home, "Trip planner", "Plan the trip. Ask first.");
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        assert_eq!(shown_to_yuki(&i, group).await.len(), 1, "it waits afresh");
        as_if_steady(&i.home);
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        assert_eq!(shown_to_yuki(&i, group).await.len(), 2);
    }

    /// **A silent group is shown nothing, and nothing is recorded**: Ann is
    /// on nobody's install.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_group_is_shown_nothing() {
        let mut i = yukis("envoy-shown-silent").await;
        i.add_stranger("ann").await;
        let group = i.group("yuki", "trip", &["e1", "ann"]).await;
        let mine = on_agent(&i, "yuki", group, "e1").await;
        let (_, e1) = i.agent("e1");
        let e = crate::dc::send_text(&e1, mine, "hello".into())
            .await
            .expect_err("silent");
        assert!(crate::floor::is_silent(&e), "{e:#}");
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        assert!(
            shown(&i.home).load().by_agent.is_empty(),
            "nothing recorded"
        );
        assert!(shown_to_yuki(&i, group).await.is_empty());
    }

    /// **A Job shown but not recorded is shown once, and the envoy goes on
    /// speaking** (the final review's I1): its store is a directory here.
    /// Two sends and two ticks show it once, and both sends arrive.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_whose_job_cannot_be_recorded_shows_it_once_and_speaks() {
        let i = yukis("envoy-shown-unwritable").await;
        std::fs::create_dir_all(i.home.join("envoy-shown.json")).unwrap();
        let group = i.group("yuki", "trip", &["j1", "e1"]).await;
        let mine = on_agent(&i, "yuki", group, "e1").await;
        let (_, e1) = i.agent("e1");
        for said in ["hello from e1", "and again"] {
            crate::dc::send_text(&e1, mine, said.into())
                .await
                .expect("shown, so it speaks");
        }
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        let shown = shown_to_yuki(&i, group).await;
        assert_eq!(shown.len(), 1, "{shown:?}");
        let texts = i.texts("yuki", group).await;
        for said in ["hello from e1", "and again"] {
            assert!(texts.iter().any(|t| t == said), "{said}: {texts:?}");
        }
    }

    /// **A group an envoy joins mid-run gets its Board on the next tick**
    /// (the final review's I2), with the envoy on it: the tick's sweep had
    /// run already, before the group existed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_an_envoy_joins_gets_its_board_on_the_next_tick() {
        let mut i = yukis("envoy-board-join").await;
        i.answer_with(
            |_, _| -> std::sync::Arc<dyn vilago_core::Runtime + Send + Sync> {
                std::sync::Arc::new(crate::hermetic::Says::new(""))
            },
        );
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        let group = i.group("yuki", "trip", &["j1", "e1"]).await;
        i.says("yuki", group, "welcome").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(shown_to_yuki(&i, group).await.len(), 1, "shown on arrival");
        let grpid = crate::dc::chat(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let slug = ConvId(grpid).slug();
        assert!(
            !crate::board::cards(&i.home)
                .load()
                .by_conv
                .contains_key(&slug),
            "a card before the tick"
        );
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        assert!(
            crate::board::cards(&i.home)
                .load()
                .by_conv
                .contains_key(&slug),
            "no card after the tick"
        );
    }

    /// **A group it was taken out of isn't one of its groups** (the final
    /// review's I3): it can't send there, so the tick doesn't try for ever.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_an_envoy_was_removed_from_is_not_one_of_its_groups() {
        let i = yukis("envoy-removed").await;
        let group = i.group("yuki", "trip", &["j1", "e1"]).await;
        on_agent(&i, "yuki", group, "e1").await;
        let (_, e1) = i.agent("e1");
        let yuki = vilago_core::HumanId("yuki".into());
        assert_eq!(its_groups(&e1, &i.st.registry, &yuki).await.len(), 1);
        let id = deltachat::contact::Contact::lookup_id_by_addr(
            i.person("yuki"),
            &crate::hermetic::address("e1"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("e1 is Yuki's contact");
        deltachat::chat::remove_contact_from_chat(i.person("yuki"), group, id)
            .await
            .unwrap();
        i.deliver().await;
        assert!(its_groups(&e1, &i.st.registry, &yuki).await.is_empty());
    }

    /// **A restart shows nothing again** (deploy's review of #1143, I2): what
    /// each group was shown is in the store, and a process that starts afresh
    /// reads it there.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_restart_shows_nothing_again() {
        let i = yukis("envoy-shown-restart").await;
        let key = e1().to_string();
        let group = i.group("yuki", "trip", &["j1", "e1"]).await;
        let mine = on_agent(&i, "yuki", group, "e1").await;
        let (_, e1) = i.agent("e1");
        crate::dc::send_text(&e1, mine, "hello from e1".into())
            .await
            .expect("e1 may speak");
        let grpid = crate::dc::chat(&e1, mine).await.unwrap().grpid;
        let sha =
            crate::agentcard::job_sha(Some("Trip planner"), Some("Plan the trip with everyone."))
                .unwrap();
        assert_eq!(
            shown(&i.home).load().by_agent[&key][&grpid],
            sha,
            "the store holds what was shown"
        );
        as_if_restarted(&i.home);
        crate::dc::send_text(&e1, mine, "and again".into())
            .await
            .expect("e1 may speak");
        on_tick(Here::new(&i.home, &i.accounts, &i.st)).await;
        assert_eq!(shown_to_yuki(&i, group).await.len(), 1);
    }

    /// **Taken out and added back, it announces its Job again** (deploy's
    /// review of #1143, 7a), as on any joining.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_added_back_announces_its_job_again() {
        let mut i = yukis("envoy-shown-readded").await;
        i.answer_with(
            |_, _| -> std::sync::Arc<dyn vilago_core::Runtime + Send + Sync> {
                std::sync::Arc::new(crate::hermetic::Says::new(""))
            },
        );
        let group = i.group("yuki", "trip", &["j1", "e1"]).await;
        i.says("yuki", group, "welcome").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(shown_to_yuki(&i, group).await.len(), 1);
        let id = deltachat::contact::Contact::lookup_id_by_addr(
            i.person("yuki"),
            &crate::hermetic::address("e1"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("e1 is Yuki's contact");
        deltachat::chat::remove_contact_from_chat(i.person("yuki"), group, id)
            .await
            .unwrap();
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        deltachat::chat::add_contact_to_chat(i.person("yuki"), group, id)
            .await
            .unwrap();
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(
            shown_to_yuki(&i, group).await.len(),
            2,
            "shown again on joining again"
        );
    }
    /// Until the clock is past `t`: dc-core keeps a group's members by the
    /// second, and drops a change in the same second as the one before it.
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

    /// e1, Yuki's contact, on his copy of a group.
    async fn e1_on_yukis(i: &Install) -> deltachat::contact::ContactId {
        deltachat::contact::Contact::lookup_id_by_addr(
            i.person("yuki"),
            &crate::hermetic::address("e1"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("e1 is Yuki's contact")
    }

    /// **Taken out and added back before anything saw it out, it announces
    /// again** (deploy's review of #1143, the forget_shown gap): both lines
    /// arrive together, as when it's quick or the harness was down.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_added_back_unseen_announces_its_job_again() {
        let mut i = yukis("envoy-shown-readded-unseen").await;
        i.answer_with(
            |_, _| -> std::sync::Arc<dyn vilago_core::Runtime + Send + Sync> {
                std::sync::Arc::new(crate::hermetic::Says::new(""))
            },
        );
        let group = i.group("yuki", "trip", &["j1", "e1"]).await;
        i.says("yuki", group, "welcome").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(shown_to_yuki(&i, group).await.len(), 1);
        let id = e1_on_yukis(&i).await;
        past(vilago_core::now()).await;
        deltachat::chat::remove_contact_from_chat(i.person("yuki"), group, id)
            .await
            .unwrap();
        past(vilago_core::now()).await;
        deltachat::chat::add_contact_to_chat(i.person("yuki"), group, id)
            .await
            .unwrap();
        i.says("yuki", group, "back again").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(
            shown_to_yuki(&i, group).await.len(),
            2,
            "not shown again on joining again"
        );
    }

    /// **A record from before joins were kept takes the join it finds**, and
    /// announces nothing again for it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_record_from_before_takes_its_join_and_announces_nothing() {
        let mut i = yukis("envoy-shown-adopt").await;
        i.answer_with(
            |_, _| -> std::sync::Arc<dyn vilago_core::Runtime + Send + Sync> {
                std::sync::Arc::new(crate::hermetic::Says::new(""))
            },
        );
        let group = i.group("yuki", "trip", &["j1"]).await;
        i.says("yuki", group, "welcome").await;
        i.deliver().await;
        let id = e1_on_yukis(&i).await;
        deltachat::chat::add_contact_to_chat(i.person("yuki"), group, id)
            .await
            .unwrap();
        i.says("yuki", group, "e1 is here").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(shown_to_yuki(&i, group).await.len(), 1);
        // As a build from before wrote it: the sha alone.
        let path = i.home.join("envoy-shown.json");
        let mut v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        v.as_object_mut().unwrap().remove("joins");
        std::fs::write(&path, serde_json::to_vec(&v).unwrap()).unwrap();
        as_if_restarted(&i.home);
        i.says("yuki", group, "still here?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(shown_to_yuki(&i, group).await.len(), 1, "announced again");
    }
}
